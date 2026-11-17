//! Download bookkeeping inside the actor.
//!
//! The engine transfers the bytes; the actor picks the path, keeps the list in
//! storage and finalizes the file. Only counters and paths are held in memory,
//! never file bytes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use core_storage::{DownloadState, NewDownload};
use engine_api::{DownloadId, EngineCommand, EngineEvent, Url};

use super::{Actor, DOWNLOADS_KEY};
use crate::{AppError, DownloadInfo};

/// Minimum time between two storage writes of one download's progress.
const PROGRESS_WRITE_MS: i64 = 1000;

/// One download that is active in this session.
pub(super) struct Live {
    row: i64,
    url: Url,
    part: PathBuf,
    final_path: PathBuf,
    received: u64,
    total: Option<u64>,
    state: DownloadState,
    last_write_ms: i64,
}

/// In-memory download state: engine id to storage row.
#[derive(Default)]
pub(super) struct Downloads {
    live: HashMap<DownloadId, Live>,
    /// Error of a `DownloadFailed` for an id we never saw requested, i.e. a
    /// `StartDownload` the engine refused at once.
    start_failure: Option<String>,
}

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn download_err(text: impl Into<String>) -> AppError {
    AppError::Download(text.into())
}

impl Actor {
    /// The folder downloads go to: the config override, else the stored
    /// `downloads.dir` (absolute), else `~/Downloads`, else `<profile>/downloads`.
    pub(super) fn downloads_dir(&self) -> PathBuf {
        if let Some(dir) = &self.config.downloads_dir {
            return dir.clone();
        }
        match self.storage.get_setting(DOWNLOADS_KEY) {
            Ok(Some(value)) if Path::new(&value).is_absolute() => return PathBuf::from(value),
            Ok(Some(value)) => eprintln!("oxira: ignoring relative downloads.dir `{value}`"),
            Ok(None) => {}
            Err(err) => eprintln!("oxira: reading downloads.dir failed: {err}"),
        }
        core_downloads::default_downloads_dir()
            .unwrap_or_else(|| self.config.profile_dir.join("downloads"))
    }

    pub(super) fn set_downloads_dir(&mut self, path: &Path) -> Result<(), AppError> {
        if !path.is_absolute() {
            return Err(AppError::InvalidDownloadsDir(format!(
                "`{}` is not an absolute path",
                path.display()
            )));
        }
        let text = path.to_str().ok_or_else(|| {
            AppError::InvalidDownloadsDir("the path is not valid UTF-8".to_owned())
        })?;
        self.storage.set_setting(DOWNLOADS_KEY, text)?;
        Ok(())
    }

    fn live_id(&self, row: i64) -> Option<DownloadId> {
        self.downloads
            .live
            .iter()
            .find(|(_, l)| l.row == row)
            .map(|(id, _)| *id)
    }

    /// Send `StartDownload` and report an immediate refusal by the engine.
    pub(super) fn start_download(&mut self, url: &Url) -> Result<(), AppError> {
        self.downloads.start_failure = None;
        let sent = self.exec(vec![EngineCommand::StartDownload {
            view: None,
            url: url.clone(),
        }]);
        self.drain_events();
        if let Some(why) = self.downloads.start_failure.take() {
            return Err(download_err(why));
        }
        sent
    }

    pub(super) fn pause_download(&mut self, row: i64) -> Result<(), AppError> {
        let id = self
            .live_id(row)
            .ok_or_else(|| download_err(format!("download {row} is not active")))?;
        let sent = self.exec(vec![EngineCommand::PauseDownload { id }]);
        self.drain_events();
        sent
    }

    /// Resume a download.
    ///
    /// A download that is live in this session continues through the engine.
    /// A stored `interrupted` download (after a restart or crash) cannot: the
    /// engine no longer knows its id and the contract has no byte-range
    /// restart yet. It is restarted from the beginning with a fresh
    /// `StartDownload` for the stored URL; the new download gets a new row, the
    /// old row becomes `cancelled` and its `.part` file is deleted. The rows are
    /// not linked (the storage has no field for it). CEF's real byte-range
    /// resume comes in M4.
    pub(super) fn resume_download(&mut self, row: i64) -> Result<(), AppError> {
        if let Some(id) = self.live_id(row) {
            let sent = self.exec(vec![EngineCommand::ResumeDownload { id }]);
            self.drain_events();
            return sent;
        }
        let record = self
            .storage
            .get_download(row)?
            .ok_or_else(|| download_err(format!("no download {row}")))?;
        if record.state != DownloadState::Interrupted {
            return Err(download_err(format!(
                "download {row} is {} and cannot be resumed",
                record.state.as_str()
            )));
        }
        let url = Url::parse(&record.url)
            .map_err(|err| download_err(format!("stored url is invalid: {err}")))?;
        // Delete the old part file first, so the new download can reuse the name.
        self.discard_stored_part(record.part_path.as_deref());
        self.start_download(&url)?;
        self.storage
            .set_download_state(row, DownloadState::Cancelled, None, None, None)?;
        Ok(())
    }

    pub(super) fn cancel_download(&mut self, row: i64) -> Result<(), AppError> {
        if let Some(id) = self.live_id(row) {
            let sent = self.exec(vec![EngineCommand::CancelDownload { id }]);
            self.drain_events();
            return sent;
        }
        let record = self
            .storage
            .get_download(row)?
            .ok_or_else(|| download_err(format!("no download {row}")))?;
        if !matches!(
            record.state,
            DownloadState::Interrupted | DownloadState::InProgress | DownloadState::Paused
        ) {
            return Err(download_err(format!(
                "download {row} is {} and cannot be cancelled",
                record.state.as_str()
            )));
        }
        self.discard_stored_part(record.part_path.as_deref());
        self.storage
            .set_download_state(row, DownloadState::Cancelled, None, None, None)?;
        Ok(())
    }

    fn discard_stored_part(&self, part: Option<&str>) {
        if let Some(part) = part
            && let Err(err) = core_downloads::discard_part(Path::new(part))
        {
            eprintln!("oxira: removing {part} failed: {err}");
        }
    }

    /// Stored downloads, newest first, with live progress overlaid.
    pub(super) fn download_infos(&self, limit: usize) -> Result<Vec<DownloadInfo>, AppError> {
        let records = self.storage.list_downloads(limit)?;
        Ok(records
            .into_iter()
            .map(|r| {
                let live = self.downloads.live.values().find(|l| l.row == r.id);
                let (state, received, total) = match live {
                    Some(l) => (
                        l.state,
                        l.received,
                        l.total
                            .or_else(|| r.total_bytes.and_then(|t| u64::try_from(t).ok())),
                    ),
                    None => (
                        r.state,
                        u64::try_from(r.received_bytes).unwrap_or(0),
                        r.total_bytes.and_then(|t| u64::try_from(t).ok()),
                    ),
                };
                DownloadInfo {
                    row_id: r.id,
                    url: r.url,
                    file_name: r.file_name,
                    path: r.final_path.or(r.part_path).map(PathBuf::from),
                    state,
                    received,
                    total,
                    error: r.error,
                    live: live.is_some(),
                }
            })
            .collect())
    }

    /// Apply a download event from the engine. Errors have no caller: stderr.
    pub(super) fn on_download_event(&mut self, event: &EngineEvent) {
        match event {
            // A private or protected window leaves no entry in the downloads
            // list: its downloads are refused (the file would otherwise be a trace).
            EngineEvent::DownloadRequested {
                id,
                view: Some(view),
                url,
                ..
            } if self.windows.is_private_view(*view) => {
                let kind = if self.windows.is_protected_view(*view) {
                    "protected"
                } else {
                    "private"
                };
                eprintln!("oxira: downloads are not available in a {kind} window: {url}");
                self.send_cancel(*id);
            }
            EngineEvent::DownloadRequested {
                id,
                url,
                suggested_name,
                mime,
                total_bytes,
                ..
            } => self.on_requested(*id, url, suggested_name, mime.as_deref(), *total_bytes),
            EngineEvent::DownloadProgress {
                id,
                received_bytes,
                total_bytes,
            } => self.on_progress(*id, *received_bytes, *total_bytes),
            EngineEvent::DownloadPaused { id } => {
                self.set_live_state(*id, DownloadState::Paused);
            }
            EngineEvent::DownloadResumed { id } => {
                self.set_live_state(*id, DownloadState::InProgress);
            }
            EngineEvent::DownloadFinished { id, .. } => self.on_finished(*id),
            EngineEvent::DownloadFailed {
                id,
                error,
                resumable,
            } => self.on_failed(*id, error, *resumable),
            EngineEvent::DownloadCancelled { id } => {
                if let Some(live) = self.downloads.live.remove(id) {
                    self.discard_stored_part(live.part.to_str());
                    self.store_state(live.row, DownloadState::Cancelled, None, None, None);
                }
            }
            _ => {}
        }
    }

    fn on_requested(
        &mut self,
        id: DownloadId,
        url: &Url,
        suggested: &str,
        mime: Option<&str>,
        total: Option<u64>,
    ) {
        let now = (self.config.clock)();
        let name = core_downloads::sanitize_file_name(suggested, url, mime);
        let total_i64 = total.map(to_i64);
        let dir = self.downloads_dir();
        let paths = std::fs::create_dir_all(&dir)
            .map_err(core_downloads::DownloadError::from)
            .and_then(|()| core_downloads::unique_paths(&dir, &name));
        let (final_path, part) = match paths {
            Ok(paths) => paths,
            Err(err) => {
                self.refuse(id, url, &name, mime, total_i64, None, &err.to_string());
                return;
            }
        };
        let file_name = final_path
            .file_name()
            .map_or_else(|| name.clone(), |n| n.to_string_lossy().into_owned());
        let new = NewDownload {
            url: url.as_str(),
            file_name: &file_name,
            part_path: Some(&part),
            mime,
            total_bytes: total_i64,
            started_ms: now,
        };
        let row = match self.storage.insert_download(&new) {
            Ok(row) => row,
            Err(err) => {
                let _ = core_downloads::discard_part(&part);
                eprintln!("oxira: recording download failed: {err}");
                self.send_cancel(id);
                return;
            }
        };
        self.downloads.live.insert(
            id,
            Live {
                row,
                url: url.clone(),
                part: part.clone(),
                final_path,
                received: 0,
                total,
                state: DownloadState::InProgress,
                last_write_ms: now,
            },
        );
        if let Err(err) = self.exec(vec![EngineCommand::SetDownloadPath { id, path: part }]) {
            self.downloads.live.remove(&id);
            let _ = core_downloads::discard_part(&self.part_of(row));
            self.send_cancel(id);
            self.store_state(
                row,
                DownloadState::Failed,
                Some(&err.to_string()),
                None,
                None,
            );
        }
    }

    fn part_of(&self, row: i64) -> PathBuf {
        match self.storage.get_download(row) {
            Ok(Some(r)) => r.part_path.map(PathBuf::from).unwrap_or_default(),
            _ => PathBuf::new(),
        }
    }

    /// Cancel in the engine and record a failed row when no path could be reserved.
    #[allow(clippy::too_many_arguments)]
    fn refuse(
        &mut self,
        id: DownloadId,
        url: &Url,
        name: &str,
        mime: Option<&str>,
        total: Option<i64>,
        part: Option<&Path>,
        why: &str,
    ) {
        self.send_cancel(id);
        let new = NewDownload {
            url: url.as_str(),
            file_name: name,
            part_path: part,
            mime,
            total_bytes: total,
            started_ms: (self.config.clock)(),
        };
        match self.storage.insert_download(&new) {
            Ok(row) => self.store_state(row, DownloadState::Failed, Some(why), None, None),
            Err(err) => eprintln!("oxira: recording failed download failed: {err}"),
        }
    }

    fn send_cancel(&self, id: DownloadId) {
        if let Err(err) = self.exec(vec![EngineCommand::CancelDownload { id }]) {
            eprintln!("oxira: cancelling download failed: {err}");
        }
    }

    fn store_state(
        &self,
        row: i64,
        state: DownloadState,
        error: Option<&str>,
        final_path: Option<&Path>,
        finished_ms: Option<i64>,
    ) {
        if let Err(err) =
            self.storage
                .set_download_state(row, state, error, final_path, finished_ms)
        {
            eprintln!("oxira: storing download state failed: {err}");
        }
    }

    /// Write the in-memory counters of `id` to storage.
    fn flush_progress(&mut self, id: DownloadId) {
        let now = (self.config.clock)();
        let Some(live) = self.downloads.live.get_mut(&id) else {
            return;
        };
        live.last_write_ms = now;
        if let Err(err) = self.storage.update_download_progress(
            live.row,
            to_i64(live.received),
            live.total.map(to_i64),
        ) {
            eprintln!("oxira: storing download progress failed: {err}");
        }
    }

    fn on_progress(&mut self, id: DownloadId, received: u64, total: Option<u64>) {
        let now = (self.config.clock)();
        let Some(live) = self.downloads.live.get_mut(&id) else {
            return;
        };
        live.received = received;
        if total.is_some() {
            live.total = total;
        }
        if now.saturating_sub(live.last_write_ms) >= PROGRESS_WRITE_MS {
            self.flush_progress(id);
        }
    }

    fn set_live_state(&mut self, id: DownloadId, state: DownloadState) {
        self.flush_progress(id);
        if let Some(live) = self.downloads.live.get_mut(&id) {
            live.state = state;
            let row = live.row;
            self.store_state(row, state, None, None, None);
        }
    }

    fn on_finished(&mut self, id: DownloadId) {
        self.flush_progress(id);
        let Some(live) = self.downloads.live.remove(&id) else {
            return;
        };
        let now = (self.config.clock)();
        match core_downloads::finalize(&live.part, &live.final_path, &live.url, now) {
            Ok(path) => {
                self.store_state(
                    live.row,
                    DownloadState::Completed,
                    None,
                    Some(&path),
                    Some(now),
                );
            }
            Err(core_downloads::DownloadError::Quarantine { path, source }) => {
                // The file is in place; only the safety flag is missing.
                let text = format!("quarantine flag not set: {source}");
                self.store_state(
                    live.row,
                    DownloadState::Completed,
                    Some(&text),
                    Some(&path),
                    Some(now),
                );
            }
            Err(err) => {
                self.store_state(
                    live.row,
                    DownloadState::Failed,
                    Some(&err.to_string()),
                    None,
                    Some(now),
                );
            }
        }
    }

    fn on_failed(&mut self, id: DownloadId, error: &str, resumable: bool) {
        if !self.downloads.live.contains_key(&id) {
            self.downloads.start_failure = Some(error.to_owned());
            return;
        }
        self.flush_progress(id);
        if resumable {
            if let Some(live) = self.downloads.live.get_mut(&id) {
                live.state = DownloadState::Interrupted;
                let row = live.row;
                self.store_state(row, DownloadState::Interrupted, Some(error), None, None);
            }
        } else if let Some(live) = self.downloads.live.remove(&id) {
            self.discard_stored_part(live.part.to_str());
            let now = (self.config.clock)();
            self.store_state(
                live.row,
                DownloadState::Failed,
                Some(error),
                None,
                Some(now),
            );
        }
    }
}
