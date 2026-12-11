//! Starting and stopping the CEF runtime in the main program, and the entry
//! point of the helper programs.

use std::ffi::{CString, c_char};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cef::args::Args;
use cef::{CefString, LogSeverity, MainArgs, Settings, execute_process, initialize};

use crate::location::{self, FRAMEWORK_BINARY, FRAMEWORK_DIR_NAME, Role};
use crate::{CefShared, EngineStartError};

fn load_framework(cef_dir: &Path) -> Result<(), EngineStartError> {
    let binary = cef_dir.join(FRAMEWORK_BINARY);
    let name = CString::new(binary.as_os_str().as_bytes())
        .map_err(|_| EngineStartError::Load(binary.clone()))?;
    // SAFETY: `name` is a valid NUL-terminated string that outlives the call;
    // `c_char` and the binding's parameter type are the same C type.
    let ok = unsafe { cef::load_library(Some(&*name.as_ptr().cast::<c_char>())) };
    if ok == 1 {
        // CEF requires the API version to be fixed before any other call.
        let _ = cef::api_hash(cef::sys::CEF_API_VERSION_LAST, 0);
        Ok(())
    } else {
        Err(EngineStartError::Load(binary))
    }
}

/// Where the macOS sandbox library lives, relative to the folder of the helper
/// executable (`X.app/Contents/Frameworks/Helper.app/Contents/MacOS`). The same
/// relative path the `cef` crate uses.
#[cfg(any(target_os = "macos", test))]
const SANDBOX_LIB_RELATIVE: &str =
    "../../../Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib";

/// The path of the sandbox library for a helper executable at `exe`.
#[cfg(any(target_os = "macos", test))]
fn sandbox_lib_path(exe: &Path) -> PathBuf {
    exe.parent().unwrap_or(exe).join(SANDBOX_LIB_RELATIVE)
}

/// Starts the macOS sandbox of a helper process. Fails closed: when the sandbox
/// library is missing the helper must not run a page without it.
#[cfg(target_os = "macos")]
fn start_sandbox(args: &Args) -> Result<cef::sandbox::Sandbox, String> {
    let exe = std::env::current_exe().map_err(|e| format!("cannot find own path: {e}"))?;
    let lib = sandbox_lib_path(&exe);
    if !lib.is_file() {
        return Err(format!("sandbox library missing: {}", lib.display()));
    }
    let mut sandbox = cef::sandbox::Sandbox::new();
    sandbox.initialize(args.as_main_args());
    Ok(sandbox)
}

/// Entry point of a helper program (renderer, GPU, ...): starts the sandbox,
/// loads the framework and runs the subprocess. Returns the process exit code.
#[must_use]
pub fn run_helper() -> i32 {
    let dir = match location::cef_dir(Role::Helper) {
        Ok(dir) => dir,
        Err(err) => {
            eprintln!("tower helper: {err}");
            return 1;
        }
    };
    let args = Args::new();
    // Declared before the framework load so it is dropped last, as CEF requires.
    #[cfg(target_os = "macos")]
    let _sandbox = match start_sandbox(&args) {
        Ok(sandbox) => sandbox,
        Err(err) => {
            eprintln!("tower helper: {err}");
            return 1;
        }
    };
    if let Err(err) = load_framework(&dir) {
        eprintln!("tower helper: {err}");
        return 1;
    }
    let code = execute_process(Some(args.as_main_args()), None, std::ptr::null_mut());
    let _ = cef::unload_library();
    code
}

/// The running CEF runtime of the main program. Create it on the main
/// thread; keep it alive until the app ends, then call [`CefRuntime::shutdown`].
pub struct CefRuntime {
    shared: CefShared,
    // CEF keeps pointers into the arguments for the life of the process.
    _args: StartArgs,
}

/// Chromium switch that replaces the macOS keychain with an in-memory mock.
const MOCK_KEYCHAIN_SWITCH: &str = "--use-mock-keychain";

/// The process arguments as CEF sees them, owning the C strings behind them.
struct StartArgs {
    main_args: Args,
    _source: Vec<CString>,
    _argv: Vec<*const c_char>,
}

impl StartArgs {
    /// The real process arguments, plus [`MOCK_KEYCHAIN_SWITCH`] when asked.
    fn new(mock_keychain: bool) -> Self {
        let mut list: Vec<String> = std::env::args().collect();
        if mock_keychain && !list.iter().any(|a| a == MOCK_KEYCHAIN_SWITCH) {
            list.push(MOCK_KEYCHAIN_SWITCH.to_owned());
        }
        let source: Vec<CString> = list
            .into_iter()
            .filter_map(|arg| CString::new(arg).ok())
            .collect();
        let mut argv: Vec<*const c_char> = source.iter().map(|a| a.as_ptr()).collect();
        let main_args = MainArgs {
            argc: i32::try_from(argv.len()).unwrap_or(i32::MAX),
            argv: argv.as_mut_ptr().cast(),
        };
        Self {
            main_args: Args::from(main_args),
            _source: source,
            _argv: argv,
        }
    }

    fn main_args(&self) -> &MainArgs {
        self.main_args.as_main_args()
    }
}

impl CefRuntime {
    /// Loads the framework (see [`location`]), starts CEF with an external
    /// message pump and returns the runtime. `cache_dir` holds CEF's profile data.
    ///
    /// `mock_keychain` is a TEST option: it adds Chromium's `--use-mock-keychain`, so this
    /// run never touches the real macOS keychain (no password dialog), and its cookies and
    /// saved passwords are not protected by it. Pass `false` for normal launches. The switch
    /// is given to the browser process only (checked with `ps`: no helper process shows it);
    /// that is enough, because the browser process owns the keychain key.
    ///
    /// # Errors
    /// [`EngineStartError`] if the framework is missing or CEF refuses to start.
    pub fn start(cache_dir: &Path, mock_keychain: bool) -> Result<Self, EngineStartError> {
        let dir = location::cef_dir(Role::Browser)?;
        load_framework(&dir)?;
        let args = StartArgs::new(mock_keychain);
        // A helper that was started by mistake as the main program ends here.
        let code = execute_process(Some(args.main_args()), None, std::ptr::null_mut());
        if code >= 0 {
            std::process::exit(code);
        }
        std::fs::create_dir_all(cache_dir).map_err(|e| EngineStartError::Cache(e.to_string()))?;
        let settings = settings(&dir, cache_dir);
        #[cfg(target_os = "macos")]
        if let Some(mtm) = objc2::MainThreadMarker::new() {
            crate::native_mac::install_app_protocol(mtm);
        }
        let mut app = crate::message_pump::app();
        if initialize(
            Some(args.main_args()),
            Some(&settings),
            Some(&mut app),
            std::ptr::null_mut(),
        ) != 1
        {
            return Err(EngineStartError::Initialize);
        }
        crate::message_pump::activate();
        Ok(Self {
            shared: CefShared::new(),
            _args: args,
        })
    }

    /// The handle for the engine and the UI loop.
    #[must_use]
    pub fn shared(&self) -> CefShared {
        self.shared.clone()
    }

    /// Closes every browser, waits (briefly) for CEF to finish them and
    /// shuts CEF down. Main thread only.
    pub fn shutdown(self) {
        self.shared.close_all();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.shared.is_idle() && Instant::now() < deadline {
            crate::message_pump::do_work();
            std::thread::sleep(Duration::from_millis(10));
        }
        crate::message_pump::deactivate();
        cef::shutdown();
        let _ = cef::unload_library();
    }
}

fn settings(cef_dir: &Path, cache_dir: &Path) -> Settings {
    // `.../X.app/Contents/MacOS/X` -> `.../X.app`
    let bundle: Option<PathBuf> = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.ancestors().nth(3).map(Path::to_path_buf));
    let mut settings = Settings {
        // The Chromium sandbox is ON for every process: the helpers start it
        // (see `run_helper`), so web content cannot reach the system.
        no_sandbox: 0,
        external_message_pump: 1,
        multi_threaded_message_loop: 0,
        windowless_rendering_enabled: 0,
        log_severity: LogSeverity::WARNING,
        framework_dir_path: CefString::from(
            cef_dir.join(FRAMEWORK_DIR_NAME).to_string_lossy().as_ref(),
        ),
        root_cache_path: CefString::from(cache_dir.to_string_lossy().as_ref()),
        cache_path: CefString::from(cache_dir.to_string_lossy().as_ref()),
        locale: CefString::from("en-US"),
        ..Settings::default()
    };
    if let Some(bundle) = bundle {
        settings.main_bundle_path = CefString::from(bundle.to_string_lossy().as_ref());
    }
    settings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sandbox_lib_is_in_the_framework_next_to_the_helper_bundle() {
        let exe = Path::new(
            "/A/Tower Browser.app/Contents/Frameworks/Tower Browser Helper.app/Contents/MacOS/h",
        );
        assert_eq!(
            sandbox_lib_path(exe),
            Path::new(
                "/A/Tower Browser.app/Contents/Frameworks/Tower Browser Helper.app/Contents/MacOS"
            )
            .join("../../../Chromium Embedded Framework.framework/Libraries/libcef_sandbox.dylib")
        );
    }
}
