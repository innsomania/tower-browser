//! Downloads through the real actor with a mock engine and temp folders.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use app_core::{
    AppError, Browser, BrowserConfig, BrowserEngine, BrowserHandle, DownloadInfo, DownloadState,
    EventSink, Url,
};
use common::{TempDir, offline};
use engine_mock::{MockConfig, MockDownload, MockEngine};

const DL: &str = "https://files.test/report.pdf";

fn u(s: &str) -> Url {
    Url::parse(s).unwrap()
}

fn body() -> Vec<u8> {
    (0..5000u32).map(|i| (i % 251) as u8).collect()
}

struct Env {
    handle: BrowserHandle,
    engine: Arc<MockEngine>,
    clock: Arc<AtomicI64>,
}

fn config(profile: &Path, dl_dir: &Path, clock: &Arc<AtomicI64>) -> BrowserConfig {
    let mut c = offline(profile.to_path_buf());
    c.downloads_dir = Some(dl_dir.to_path_buf());
    let clock = Arc::clone(clock);
    c.clock = Arc::new(move || clock.load(Ordering::SeqCst));
    c
}

async fn start(profile: &Path, dl_dir: &Path, spec: MockDownload) -> Env {
    let clock = Arc::new(AtomicI64::new(1_000_000));
    let mut mock = MockConfig::default();
    mock.downloads.insert(u(DL), spec);
    let slot: Arc<std::sync::Mutex<Option<Arc<MockEngine>>>> = Arc::default();
    let put = Arc::clone(&slot);
    let (handle, _) = Browser::start(
        config(profile, dl_dir, &clock),
        move |sink: Arc<dyn EventSink>| {
            let engine = Arc::new(MockEngine::with_config(sink, mock));
            *put.lock().unwrap() = Some(Arc::clone(&engine));
            engine as Arc<dyn BrowserEngine>
        },
    )
    .await
    .unwrap();
    let engine = slot.lock().unwrap().take().unwrap();
    Env {
        handle,
        engine,
        clock,
    }
}

async fn list(env: &Env) -> Vec<DownloadInfo> {
    env.handle.downloads(50).await.unwrap()
}

/// Pump the mock to the end, then let the actor apply the events.
async fn finish(env: &Env) {
    env.engine.run_downloads_to_end();
    list(env).await;
}

async fn pump(env: &Env) {
    env.engine.pump_downloads();
    list(env).await;
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

#[tokio::test]
async fn mock_page_download_lands_in_folder_end_to_end() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let folder = dl.path().join("not-yet");
    let env = start(
        profile.path(),
        &folder,
        MockDownload::new("report.pdf", body()).with_chunk(1000),
    )
    .await;
    assert!(!folder.exists(), "created only when a download starts");

    env.handle.open_tab(DL, true).await.unwrap();
    let rows = list(&env).await;
    assert_eq!(rows.len(), 1);
    assert!(folder.exists());
    assert!(rows[0].live && rows[0].state == DownloadState::InProgress);
    finish(&env).await;

    let rows = list(&env).await;
    assert_eq!(rows[0].state, DownloadState::Completed);
    assert!(!rows[0].live);
    let path = rows[0].path.clone().unwrap();
    assert_eq!(path, folder.join("report.pdf"));
    assert_eq!(std::fs::read(&path).unwrap(), body());
    assert_eq!(files_in(&folder), ["report.pdf"], "no .part left");
    assert_eq!(rows[0].received, 5000);
    assert_eq!(rows[0].total, Some(5000));
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(out.status.success(), "quarantine flag missing");
        assert!(String::from_utf8_lossy(&out.stdout).starts_with("0081;"));
    }
}

#[tokio::test]
async fn same_name_twice_gets_a_number() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let env = start(
        profile.path(),
        dl.path(),
        MockDownload::new("a.zip", body()),
    )
    .await;
    for _ in 0..2 {
        env.handle.start_download(&u(DL)).await.unwrap();
        finish(&env).await;
    }
    assert_eq!(files_in(dl.path()), ["a (1).zip", "a.zip"]);
    let rows = list(&env).await;
    assert_eq!(rows[0].file_name, "a (1).zip");
    assert!(rows.iter().all(|r| r.state == DownloadState::Completed));
}

#[tokio::test]
async fn progress_pause_resume() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let env = start(
        profile.path(),
        dl.path(),
        MockDownload::new("a.bin", body()).with_chunk(1000),
    )
    .await;
    env.handle.start_download(&u(DL)).await.unwrap();
    pump(&env).await;
    let row = list(&env).await[0].row_id;
    assert_eq!(list(&env).await[0].received, 1000);

    env.handle.pause_download(row).await.unwrap();
    assert_eq!(list(&env).await[0].state, DownloadState::Paused);
    pump(&env).await;
    assert_eq!(
        list(&env).await[0].received,
        1000,
        "no progress while paused"
    );

    env.handle.resume_download(row).await.unwrap();
    assert_eq!(list(&env).await[0].state, DownloadState::InProgress);
    finish(&env).await;
    let rows = list(&env).await;
    assert_eq!(rows[0].state, DownloadState::Completed);
    assert_eq!(
        std::fs::read(rows[0].path.as_ref().unwrap()).unwrap(),
        body()
    );
}

#[tokio::test]
async fn cancel_removes_part_file() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let env = start(
        profile.path(),
        dl.path(),
        MockDownload::new("a.bin", body()).with_chunk(1000),
    )
    .await;
    env.handle.start_download(&u(DL)).await.unwrap();
    pump(&env).await;
    assert_eq!(files_in(dl.path()), ["a.bin.part"]);
    let row = list(&env).await[0].row_id;
    env.handle.cancel_download(row).await.unwrap();
    assert!(files_in(dl.path()).is_empty());
    let rows = list(&env).await;
    assert_eq!(rows[0].state, DownloadState::Cancelled);
    assert!(!rows[0].live);
    assert!(env.handle.pause_download(row).await.is_err());
}

#[tokio::test]
async fn resumable_failure_is_interrupted_and_resumes_in_session() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let env = start(
        profile.path(),
        dl.path(),
        MockDownload::new("a.bin", body())
            .with_chunk(1000)
            .with_fail_after(2000),
    )
    .await;
    env.handle.start_download(&u(DL)).await.unwrap();
    finish(&env).await;
    let rows = list(&env).await;
    assert_eq!(rows[0].state, DownloadState::Interrupted);
    assert!(rows[0].live);
    assert_eq!(rows[0].received, 2000);
    assert!(
        rows[0]
            .error
            .as_deref()
            .unwrap()
            .contains("connection lost")
    );

    env.handle.resume_download(rows[0].row_id).await.unwrap();
    finish(&env).await;
    let rows = list(&env).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, DownloadState::Completed);
    assert_eq!(
        std::fs::read(rows[0].path.as_ref().unwrap()).unwrap(),
        body()
    );
}

#[tokio::test]
async fn restart_marks_interrupted_and_resume_starts_a_new_download() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let spec = MockDownload::new("a.bin", body()).with_chunk(1000);
    let env = start(profile.path(), dl.path(), spec.clone()).await;
    env.handle.start_download(&u(DL)).await.unwrap();
    pump(&env).await;
    env.handle.shutdown().await.unwrap();
    drop(env);

    let env = start(profile.path(), dl.path(), spec).await;
    let rows = list(&env).await;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, DownloadState::Interrupted);
    assert!(!rows[0].live);
    let old = rows[0].row_id;
    let old_part = rows[0].path.clone().unwrap();
    assert!(old_part.exists());
    assert!(env.handle.pause_download(old).await.is_err());

    env.handle.resume_download(old).await.unwrap();
    finish(&env).await;
    let rows = list(&env).await;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].state, DownloadState::Completed);
    assert_ne!(rows[0].row_id, old);
    assert_eq!(
        std::fs::read(rows[0].path.as_ref().unwrap()).unwrap(),
        body()
    );
    let old_row = rows.iter().find(|r| r.row_id == old).unwrap();
    assert_eq!(old_row.state, DownloadState::Cancelled);
    assert!(!old_part.exists());
    assert_eq!(files_in(dl.path()), ["a.bin"]);
    // A finished download cannot be resumed or cancelled.
    assert!(env.handle.resume_download(rows[0].row_id).await.is_err());
    assert!(env.handle.cancel_download(rows[0].row_id).await.is_err());
}

#[tokio::test]
async fn interrupted_download_can_be_cancelled_after_restart() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let spec = MockDownload::new("a.bin", body()).with_chunk(1000);
    let env = start(profile.path(), dl.path(), spec.clone()).await;
    env.handle.start_download(&u(DL)).await.unwrap();
    pump(&env).await;
    env.handle.shutdown().await.unwrap();
    drop(env);

    let env = start(profile.path(), dl.path(), spec).await;
    let row = list(&env).await[0].row_id;
    env.handle.cancel_download(row).await.unwrap();
    assert!(files_in(dl.path()).is_empty());
    assert_eq!(list(&env).await[0].state, DownloadState::Cancelled);
}

#[tokio::test]
async fn progress_writes_are_throttled_to_one_per_second() {
    let profile = TempDir::new();
    let dl = TempDir::new();
    let env = start(
        profile.path(),
        dl.path(),
        MockDownload::new("a.bin", body()).with_chunk(500),
    )
    .await;
    env.handle.start_download(&u(DL)).await.unwrap();
    let stored = || {
        let (s, _) = core_storage::Storage::open(&profile.path().join("oxira.db")).unwrap();
        s.list_downloads(1).unwrap()[0].received_bytes
    };
    for _ in 0..4 {
        pump(&env).await;
    }
    assert_eq!(stored(), 0, "fixed clock: nothing written yet");
    assert_eq!(list(&env).await[0].received, 2000, "memory is current");
    env.clock.fetch_add(1000, Ordering::SeqCst);
    pump(&env).await;
    assert_eq!(stored(), 2500);
    pump(&env).await;
    assert_eq!(stored(), 2500, "again throttled");
    finish(&env).await;
    assert_eq!(stored(), 5000, "final value always written");
}

#[tokio::test]
async fn downloads_dir_setting_and_errors() {
    let profile = TempDir::new();
    let clock = Arc::new(AtomicI64::new(1));
    let mut c = offline(profile.path().to_path_buf());
    c.clock = {
        let clock = Arc::clone(&clock);
        Arc::new(move || clock.load(Ordering::SeqCst))
    };
    let (handle, _) = Browser::start(c, |sink| Arc::new(MockEngine::new(sink)))
        .await
        .unwrap();
    let default = handle.downloads_dir().await.unwrap();
    assert!(default.is_absolute());
    assert!(matches!(
        handle.set_downloads_dir(Path::new("rel/dir")).await,
        Err(AppError::InvalidDownloadsDir(_))
    ));
    let chosen: PathBuf = profile.path().join("mine");
    handle.set_downloads_dir(&chosen).await.unwrap();
    assert_eq!(handle.downloads_dir().await.unwrap(), chosen);
    assert!(!chosen.exists());
    // A URL the engine has no download for fails at once and says why.
    let err = handle.start_download(&u(DL)).await.unwrap_err();
    assert!(matches!(err, AppError::Download(m) if m.contains("no download at")));
    assert!(handle.downloads(10).await.unwrap().is_empty());
    handle.shutdown().await.unwrap();
}
