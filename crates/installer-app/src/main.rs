//! `installer-app`: the small installer window. All logic lives in the library.

#![deny(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;

use installer::InstallOptions;
use installer_app::{
    AppArgs, DEFAULT_DEST, PhaseKind, RunGate, ViewState, display, launch_with_open, open_app,
    parse_app_args, product_name, run,
};
use slint::ComponentHandle;

// The code Slint generates uses `unsafe`; everything hand-written here denies it.
#[allow(unsafe_code, clippy::all, clippy::pedantic)]
mod ui {
    slint::include_modules!();
}
use ui::{InstallerWindow, Phase};

fn apply(window: &InstallerWindow, state: &ViewState) {
    let shown = display(state);
    window.set_phase(match shown.phase {
        PhaseKind::Working => Phase::Working,
        PhaseKind::Failed => Phase::Failed,
        PhaseKind::Finished => Phase::Finished,
    });
    window.set_status(shown.status.into());
    window.set_fraction(shown.fraction);
}

/// Starts one run on a background thread (own runtime). Does nothing while a run is going.
fn start_run(window: &InstallerWindow, args: &AppArgs, gate: &Arc<RunGate>) {
    if !gate.try_start() {
        return;
    }
    let weak = window.as_weak();
    let gate = Arc::clone(gate);
    let opts = InstallOptions::production(args.dest.clone(), args.channel);
    std::thread::spawn(move || {
        let send = |state: ViewState| {
            let weak = weak.clone();
            // The window may be gone already; then there is nothing to update.
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(window) = weak.upgrade() {
                    apply(&window, &state);
                }
            });
        };
        match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => {
                runtime.block_on(run(&opts, &send));
            }
            Err(_) => send(ViewState::Failed {
                message: "Could not start the installer. Try again.".to_owned(),
            }),
        }
        gate.finish();
    });
}

fn main() -> std::process::ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_app_args(&args, &PathBuf::from(DEFAULT_DEST)) {
        Ok(args) => args,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("{}", installer_app::USAGE);
            return std::process::ExitCode::from(2);
        }
    };
    let window = match InstallerWindow::new() {
        Ok(window) => window,
        Err(e) => {
            eprintln!("error: cannot create the window: {e}");
            return std::process::ExitCode::FAILURE;
        }
    };
    window.set_product(product_name().into());
    let gate = Arc::new(RunGate::new());

    window.on_retry({
        let weak = window.as_weak();
        let args = args.clone();
        let gate = Arc::clone(&gate);
        move || {
            if let Some(window) = weak.upgrade() {
                apply(
                    &window,
                    &ViewState::Working {
                        step: "Starting…".to_owned(),
                        fraction: 0.0,
                    },
                );
                start_run(&window, &args, &gate);
            }
        }
    });
    window.on_open_app({
        let dest = args.dest.clone();
        move || {
            open_app(&dest, &launch_with_open);
            let _ = slint::quit_event_loop();
        }
    });
    window.on_quit(|| {
        let _ = slint::quit_event_loop();
    });

    apply(
        &window,
        &ViewState::Working {
            step: "Starting…".to_owned(),
            fraction: 0.0,
        },
    );
    start_run(&window, &args, &gate);
    if let Err(e) = window.run() {
        eprintln!("error: {e}");
        return std::process::ExitCode::FAILURE;
    }
    std::process::ExitCode::SUCCESS
}
