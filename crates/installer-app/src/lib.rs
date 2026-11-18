//! Window-free logic of the small installer window (`installer-app`).
//!
//! The binary (`src/main.rs`) shows a small window (`ui/installer.slint`) with one status line
//! and a progress bar. This library holds everything that can be tested without a window:
//!
//! * [`on_progress`] / [`on_result`]: map the steps and the result of `installer::install` to a
//!   [`ViewState`] (plain English, no paths, no stack text).
//! * [`display`]: turns a [`ViewState`] into what the window shows.
//! * [`run`]: one install run that reports the states in order.
//! * [`RunGate`]: lets only one run go at a time ("Try again" starts a new run).
//! * [`open_app`]: opens `<dest>/<APP_BUNDLE_NAME>` through an injected launcher.
//! * [`parse_app_args`]: `installer-app [--dest <dir>] [--channel stable|beta]`.
//!
//! # Not done yet
//!
//! * The real run (installing into `/Applications`) happens at the final build.
//! * The code signature check is off until the Developer ID certificate exists
//!   ([`installer::InstallOptions::verify_signature`] stays `false`).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use core_update::{Channel, FileKind, UpdateError};
use installer::{
    APP_BUNDLE_NAME, CliError, InstallError, InstallOptions, InstallReport, Progress, install,
    parse_args,
};

/// Where the app is installed when `--dest` is not given. The only place that holds it.
pub const DEFAULT_DEST: &str = "/Applications";

/// The macOS tool that opens an app bundle (absolute path, no shell).
const OPEN_TOOL: &str = "/usr/bin/open";

/// What the window is in.
#[derive(Debug, Clone, PartialEq)]
pub enum ViewState {
    Working {
        step: String,
        fraction: f32,
    },
    Failed {
        message: String,
    },
    Finished {
        version: String,
    },
    /// Already the newest version; the app can be opened.
    UpToDate {
        version: String,
    },
}

/// Which buttons the window shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhaseKind {
    /// No buttons; closing the window quits.
    Working,
    /// "Try again" and "Quit".
    Failed,
    /// "Open" and "Quit".
    Finished,
}

/// What the window shows for a [`ViewState`].
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    pub phase: PhaseKind,
    pub status: String,
    pub fraction: f32,
}

/// The product name for the window title: the bundle name without `.app`.
pub fn product_name() -> &'static str {
    APP_BUNDLE_NAME
        .strip_suffix(".app")
        .unwrap_or(APP_BUNDLE_NAME)
}

fn working(step: &str, fraction: f32) -> ViewState {
    ViewState::Working {
        step: step.to_owned(),
        fraction,
    }
}

/// Maps one installer step to a state. The fractions never go down in the order the installer
/// reports the steps.
pub fn on_progress(progress: &Progress) -> ViewState {
    match progress {
        Progress::Fetching => working("Checking for the latest version…", 0.05),
        Progress::Downloading(FileKind::App) => working("Downloading the app…", 0.15),
        Progress::Downloading(FileKind::Engine) => working("Downloading the web engine…", 0.45),
        Progress::Unpacking(FileKind::App) => working("Unpacking the app…", 0.70),
        Progress::Unpacking(FileKind::Engine) => working("Unpacking the web engine…", 0.80),
        Progress::Installing => working("Installing…", 0.90),
        Progress::Done(version) => ViewState::Finished {
            version: version.to_string(),
        },
    }
}

/// Maps the end of a run to a state. `dest` is only used for its folder name in a message.
pub fn on_result(result: Result<InstallReport, InstallError>, dest: &Path) -> ViewState {
    match result {
        Ok(report) => ViewState::Finished {
            version: report.version.to_string(),
        },
        Err(InstallError::NotNewer { installed, .. }) => ViewState::UpToDate {
            version: installed.to_string(),
        },
        Err(e) => ViewState::Failed {
            message: failure_message(&e, dest),
        },
    }
}

fn failure_message(error: &InstallError, dest: &Path) -> String {
    match error {
        InstallError::Update(
            UpdateError::Client(_)
            | UpdateError::Network(_)
            | UpdateError::Http(_)
            | UpdateError::Incomplete
            | UpdateError::BadResponse(_),
        ) => "Could not reach the update server. Check your connection and try again.".to_owned(),
        InstallError::Update(
            UpdateError::BadSignature
            | UpdateError::BadSignatureEncoding
            | UpdateError::HashMismatch
            | UpdateError::Invalid(_)
            | UpdateError::TooLarge,
        )
        | InstallError::UnsafeArchive(_)
        | InstallError::MissingKind(_)
        | InstallError::SignatureCheckFailed
        | InstallError::PreparedInvalid(_) => {
            "The download did not pass the safety check. Try again.".to_owned()
        }
        InstallError::Update(UpdateError::Io(_))
        | InstallError::Io(_)
        | InstallError::ToolFailed { .. }
        // `NotNewer` is a success and never gets here; kept so a new variant must be decided.
        | InstallError::NotNewer { .. } => {
            let folder = dest
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("the destination folder");
            format!("Could not install into {folder}. Try again.")
        }
    }
}

/// What the window shows for a state.
pub fn display(state: &ViewState) -> Display {
    match state {
        ViewState::Working { step, fraction } => Display {
            phase: PhaseKind::Working,
            status: step.clone(),
            fraction: *fraction,
        },
        ViewState::Failed { message } => Display {
            phase: PhaseKind::Failed,
            status: message.clone(),
            fraction: 0.0,
        },
        ViewState::Finished { version } => Display {
            phase: PhaseKind::Finished,
            status: format!("Version {version} is installed."),
            fraction: 1.0,
        },
        ViewState::UpToDate { version } => Display {
            phase: PhaseKind::Finished,
            status: format!("Version {version} is already installed and up to date."),
            fraction: 1.0,
        },
    }
}

/// Runs one install and reports the states in order: a `Working` state per step, then exactly
/// one final state (`Finished`, `UpToDate` or `Failed`), which is also returned.
pub async fn run(opts: &InstallOptions, report: &dyn Fn(ViewState)) -> ViewState {
    let result = install(opts, &|p| {
        // The final state comes from the result, so `Done` is not reported twice.
        if !matches!(p, Progress::Done(_)) {
            report(on_progress(&p));
        }
    })
    .await;
    let last = on_result(result, &opts.dest);
    report(last.clone());
    last
}

/// Lets only one run go at a time.
#[derive(Debug, Default)]
pub struct RunGate(AtomicBool);

impl RunGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// True when the caller may start a run; it must call [`RunGate::finish`] afterwards.
    pub fn try_start(&self) -> bool {
        self.0
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }

    /// Ends a run started with [`RunGate::try_start`].
    pub fn finish(&self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Builds `<dest>/<APP_BUNDLE_NAME>` and gives it to `launcher` once.
pub fn open_app(dest: &Path, launcher: &dyn Fn(&Path)) {
    launcher(&dest.join(APP_BUNDLE_NAME));
}

/// The real launcher: `/usr/bin/open <path>` (absolute tool path, argument array, no shell).
pub fn launch_with_open(path: &Path) {
    if let Err(e) = std::process::Command::new(OPEN_TOOL).arg(path).spawn() {
        eprintln!("error: cannot open the app: {e}");
    }
}

/// Parsed command line of `installer-app`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppArgs {
    pub dest: PathBuf,
    pub channel: Channel,
}

/// Usage text printed after an argument error.
pub const USAGE: &str = "usage: installer-app [--dest <dir>] [--channel stable|beta]";

/// Parses the arguments after the program name. Without `--dest` the destination is
/// `default_dest`. Only `--dest` and `--channel` are accepted; the rules for them are those of
/// `installer::parse_args`.
///
/// # Errors
/// [`CliError`] for a bad channel, a flag without its value, or an unknown argument.
pub fn parse_app_args(args: &[String], default_dest: &Path) -> Result<AppArgs, CliError> {
    let mut checked = Vec::with_capacity(args.len() + 2);
    let mut has_dest = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dest" | "--channel" => {
                has_dest |= arg == "--dest";
                checked.push(arg.clone());
                if let Some(value) = it.next() {
                    checked.push(value.clone());
                }
            }
            other => return Err(CliError::Unknown(other.to_owned())),
        }
    }
    if !has_dest {
        checked.push("--dest".to_owned());
        checked.push(default_dest.to_string_lossy().into_owned());
    }
    let cli = parse_args(&checked)?;
    Ok(AppArgs {
        dest: cli.dest,
        channel: cli.channel,
    })
}

#[cfg(test)]
mod tests;
