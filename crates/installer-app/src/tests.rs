use std::cell::RefCell;
use std::path::{Path, PathBuf};

use core_update::{Channel, FileKind, UpdateError, Version};
use installer::testkit::{
    FAKE_HOST, Package, TempDir, app_zip, engine_zip, plain_client, public_key, serve,
};
use installer::{APP_BUNDLE_NAME, InstallError, InstallOptions, InstallReport, Progress};

use super::*;

fn all_steps() -> Vec<Progress> {
    vec![
        Progress::Fetching,
        Progress::Downloading(FileKind::App),
        Progress::Downloading(FileKind::Engine),
        Progress::Unpacking(FileKind::App),
        Progress::Unpacking(FileKind::Engine),
        Progress::Installing,
    ]
}

fn fraction_of(state: &ViewState) -> f32 {
    match state {
        ViewState::Working { fraction, .. } => *fraction,
        other => panic!("not a working state: {other:?}"),
    }
}

#[test]
fn every_step_has_a_line_and_fractions_never_go_down() {
    let mut last = 0.0_f32;
    for step in all_steps() {
        let state = on_progress(&step);
        let ViewState::Working { step: line, .. } = &state else {
            panic!("expected Working for {step:?}");
        };
        assert!(!line.is_empty());
        let f = fraction_of(&state);
        assert!(f > last, "{step:?} did not move forward: {f} <= {last}");
        assert!(f < 1.0);
        last = f;
    }
}

#[test]
fn done_means_finished() {
    assert_eq!(
        on_progress(&Progress::Done(Version::new(1, 2, 3))),
        ViewState::Finished {
            version: "1.2.3".to_owned()
        }
    );
}

#[test]
fn success_is_finished() {
    let report = InstallReport {
        version: Version::new(2, 0, 0),
        app_path: PathBuf::from("/x/Tower Browser.app"),
        replaced_existing: false,
    };
    assert_eq!(
        on_result(Ok(report), Path::new("/x")),
        ViewState::Finished {
            version: "2.0.0".to_owned()
        }
    );
}

#[test]
fn not_newer_is_up_to_date() {
    let err = InstallError::NotNewer {
        installed: Version::new(1, 5, 0),
        available: Version::new(1, 5, 0),
    };
    assert_eq!(
        on_result(Err(err), Path::new("/x")),
        ViewState::UpToDate {
            version: "1.5.0".to_owned()
        }
    );
    let shown = display(&ViewState::UpToDate {
        version: "1.5.0".to_owned(),
    });
    assert_eq!(shown.phase, PhaseKind::Finished);
}

fn message_of(err: InstallError, dest: &str) -> String {
    match on_result(Err(err), Path::new(dest)) {
        ViewState::Failed { message } => message,
        other => panic!("expected Failed, got {other:?}"),
    }
}

#[test]
fn each_error_group_has_a_plain_message_without_paths() {
    let dest = "/Users/someone/private/Apps";
    let network = [
        InstallError::Update(UpdateError::Network("dns /secret/x failed".to_owned())),
        InstallError::Update(UpdateError::Http(503)),
        InstallError::Update(UpdateError::Incomplete),
        InstallError::Update(UpdateError::Client("tls".to_owned())),
        InstallError::Update(UpdateError::BadResponse("range")),
    ];
    for e in network {
        assert_eq!(
            message_of(e, dest),
            "Could not reach the update server. Check your connection and try again."
        );
    }
    let safety = [
        InstallError::Update(UpdateError::HashMismatch),
        InstallError::Update(UpdateError::BadSignature),
        InstallError::Update(UpdateError::BadSignatureEncoding),
        InstallError::Update(UpdateError::Invalid("x")),
        InstallError::Update(UpdateError::TooLarge),
        InstallError::UnsafeArchive("../../etc/passwd".to_owned()),
        InstallError::MissingKind("engine"),
        InstallError::SignatureCheckFailed,
        InstallError::PreparedInvalid("app is missing"),
    ];
    for e in safety {
        assert_eq!(
            message_of(e, dest),
            "The download did not pass the safety check. Try again."
        );
    }
    let local = [
        InstallError::Io(std::io::Error::other("/Users/someone/private/Apps/x")),
        InstallError::Update(UpdateError::Io(std::io::Error::other("boom"))),
        InstallError::ToolFailed {
            tool: "ditto",
            status: Some(1),
        },
    ];
    for e in local {
        let m = message_of(e, dest);
        assert_eq!(m, "Could not install into Apps. Try again.");
        assert!(!m.contains('/'));
    }
}

#[test]
fn messages_never_contain_a_full_path() {
    let all = [
        InstallError::Io(std::io::Error::other("/a/b/c")),
        InstallError::UnsafeArchive("/a/b".to_owned()),
        InstallError::Update(UpdateError::Network("/a/b".to_owned())),
    ];
    for e in all {
        assert!(!message_of(e, "/Applications").contains("/a/b"));
    }
}

#[test]
fn display_matches_the_state() {
    let w = display(&ViewState::Working {
        step: "Installing…".to_owned(),
        fraction: 0.9,
    });
    assert_eq!(w.phase, PhaseKind::Working);
    assert_eq!(w.status, "Installing…");
    let f = display(&ViewState::Failed {
        message: "oops".to_owned(),
    });
    assert_eq!(f.phase, PhaseKind::Failed);
    assert_eq!(f.status, "oops");
    let d = display(&ViewState::Finished {
        version: "1.0.0".to_owned(),
    });
    assert_eq!(d.phase, PhaseKind::Finished);
    assert!((d.fraction - 1.0).abs() < f32::EPSILON);
}

#[test]
fn product_name_is_the_bundle_name_without_extension() {
    assert_eq!(format!("{}.app", product_name()), APP_BUNDLE_NAME);
}

#[test]
fn open_app_calls_the_launcher_once_with_the_bundle_path() {
    let calls = RefCell::new(Vec::new());
    open_app(Path::new("/some/dest"), &|p| {
        calls.borrow_mut().push(p.to_path_buf());
    });
    assert_eq!(
        *calls.borrow(),
        vec![PathBuf::from("/some/dest").join(APP_BUNDLE_NAME)]
    );
}

#[test]
fn only_one_run_at_a_time() {
    let gate = RunGate::new();
    assert!(gate.try_start());
    assert!(!gate.try_start());
    gate.finish();
    assert!(gate.try_start());
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn args_default_dest_dest_and_channel() {
    let default = Path::new("/default/place");
    let a = parse_app_args(&args(&[]), default).unwrap();
    assert_eq!(a.dest, default);
    assert_eq!(a.channel, Channel::Stable);
    let b = parse_app_args(&args(&["--dest", "/tmp/x", "--channel", "beta"]), default).unwrap();
    assert_eq!(b.dest, Path::new("/tmp/x"));
    assert_eq!(b.channel, Channel::Beta);
}

#[test]
fn args_errors() {
    let default = Path::new("/default/place");
    assert!(matches!(
        parse_app_args(&args(&["--channel", "nightly"]), default),
        Err(installer::CliError::BadChannel(_))
    ));
    assert!(matches!(
        parse_app_args(&args(&["--dest"]), default),
        Err(installer::CliError::MissingValue(_))
    ));
    assert!(matches!(
        parse_app_args(&args(&["--force"]), default),
        Err(installer::CliError::Unknown(_))
    ));
    assert!(matches!(
        parse_app_args(&args(&["--staging", "/x"]), default),
        Err(installer::CliError::Unknown(_))
    ));
}

fn test_opts(base: &str, dest: &Path, staging: &Path) -> InstallOptions {
    let mut o = InstallOptions::production(dest.to_path_buf(), Channel::Stable);
    o.base_url = base.to_owned();
    o.keys = vec![public_key()];
    o.client = Some(plain_client());
    o.url_prefix_map = Some((FAKE_HOST.to_owned(), base.to_owned()));
    o.staging_base = Some(staging.to_path_buf());
    o
}

#[tokio::test]
async fn end_to_end_run_reports_states_in_order_and_finishes() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    let base = serve(
        "1.2.0",
        vec![
            Package::new("app", app_zip("v1", None)),
            Package::new("engine", engine_zip(None)),
        ],
    )
    .await;
    let states = RefCell::new(Vec::new());
    let last = run(&test_opts(&base, &dest, &staging), &|s| {
        states.borrow_mut().push(s);
    })
    .await;
    let states = states.into_inner();
    assert_eq!(
        last,
        ViewState::Finished {
            version: "1.2.0".to_owned()
        }
    );
    assert_eq!(states.last(), Some(&last));
    // One Working state per step, in order and never going down, then exactly one final state.
    assert_eq!(states.len(), all_steps().len() + 1);
    let mut prev = 0.0_f32;
    for (state, step) in states.iter().zip(all_steps()) {
        assert_eq!(*state, on_progress(&step));
        let f = fraction_of(state);
        assert!(f > prev);
        prev = f;
    }
    assert!(dest.join(APP_BUNDLE_NAME).exists());
}

#[tokio::test]
async fn failed_run_ends_in_failed_and_a_retry_can_succeed() {
    let t = TempDir::new();
    let (dest, staging) = (t.path().join("dest"), t.path().join("staging"));
    // Nothing listens on port 1 of the local machine: a network failure, no real network.
    let mut bad = test_opts("http://127.0.0.1:1", &dest, &staging);
    bad.url_prefix_map = None;
    let last = run(&bad, &|_| {}).await;
    assert_eq!(
        last,
        ViewState::Failed {
            message: "Could not reach the update server. Check your connection and try again."
                .to_owned()
        }
    );
    let base = serve(
        "1.0.0",
        vec![
            Package::new("app", app_zip("v1", None)),
            Package::new("engine", engine_zip(None)),
        ],
    )
    .await;
    let again = run(&test_opts(&base, &dest, &staging), &|_| {}).await;
    assert!(matches!(again, ViewState::Finished { .. }));
}
