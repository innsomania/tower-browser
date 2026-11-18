//! Small installer: downloads the app and the engine from the update server,
//! checks them, and installs them into a destination folder.
//!
//! # Flow ([`install`])
//!
//! 1. Clean leftovers of a crashed run in `<dest>` (see [`swap`](crate)).
//! 2. Fetch the signed manifest (`core_update::fetch_manifest_from`).
//! 3. Downgrade guard: if an app is already in `<dest>` and its version is
//!    known (given, or `CFBundleShortVersionString` of its `Info.plist`), the
//!    manifest must be strictly newer, unless `force`.
//! 4. Download the `app` and `engine` packages into a private staging folder.
//! 5. Unpack each zip safely, put the engine framework into
//!    `<app>/Contents/Frameworks/`, optionally check the code signature.
//! 6. Swap the new app into `<dest>` with rollback.
//! 7. Remove the staging folder (also when something failed).
//!
//! # Trust rules
//!
//! * The manifest is only used after its Ed25519 signature is checked against
//!   the trusted keys; it is never parsed before.
//! * A package is only used after its SHA-256 equals the signed manifest
//!   (`core_update::download_file` renames to the final name only then).
//! * Archives are unpacked by the rules in the `unpack` module: entry list
//!   checked before extraction, then the extracted tree is checked (no path
//!   or link may leave the folder, no special or setuid files).
//! * External tools (`zipinfo`, `ditto`, `codesign`) run by absolute path,
//!   never through a shell.
//!
//! # Swap and rollback
//!
//! The new app is staged next to the target as `.<name>.new`, the old app is
//! renamed to `.<name>.old`, the new one is renamed in, then the backup is
//! removed. A failure after the old app was moved away restores it.
//!
//! # Not done yet
//!
//! * The Developer ID signature check is off by default
//!   ([`InstallOptions::verify_signature`]) until the certificate exists.
//! * The real install into `/Applications` happens at the final build; the
//!   CLI has no default destination.
//! * [`install`] runs its unpack/swap steps on the calling thread; a window
//!   (M5e3) should call it from its own worker thread and read [`Progress`].

mod cli;
mod swap;
mod unpack;

#[cfg(test)]
mod testkit;

use std::path::{Path, PathBuf};

use core_update::{
    Channel, FileKind, PublicKey, TRUSTED_KEYS, UPDATE_BASE_URL, UpdateError, Version,
    build_client, download_file, fetch_manifest_from,
};

pub use cli::{Cli, CliError, USAGE, parse_args};

/// Name of the app bundle inside the destination. The product will be
/// renamed later; this is the only place that holds the name.
pub const APP_BUNDLE_NAME: &str = "Oxira.app";

/// Name of the engine framework that goes into `Contents/Frameworks`.
pub const ENGINE_FRAMEWORK_NAME: &str = "Chromium Embedded Framework.framework";

/// Everything that can go wrong while installing.
#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error(transparent)]
    Update(#[from] UpdateError),
    #[error("unsafe archive: {0}")]
    UnsafeArchive(String),
    #[error("the update list has no {0} package")]
    MissingKind(&'static str),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{tool} failed (exit status {status:?})")]
    ToolFailed {
        tool: &'static str,
        status: Option<i32>,
    },
    #[error("installed version {installed} is not older than {available}")]
    NotNewer {
        installed: Version,
        available: Version,
    },
    #[error("code signature check failed")]
    SignatureCheckFailed,
}

/// Steps reported while installing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Fetching,
    Downloading(FileKind),
    Unpacking(FileKind),
    Installing,
    Done(Version),
}

/// Options for [`install`].
#[derive(Debug, Clone)]
pub struct InstallOptions {
    /// Folder that holds (or will hold) the app bundle.
    pub dest: PathBuf,
    pub channel: Channel,
    /// Folder under which a fresh private working folder is made and removed
    /// again. Default: the system temp folder.
    pub staging_base: Option<PathBuf>,
    /// Install even when the manifest is not newer.
    pub force: bool,
    /// Run `codesign --verify --deep --strict` on the assembled app. Off by
    /// default until the Developer ID certificate exists.
    pub verify_signature: bool,
    /// The installed version, when the caller knows it. Otherwise it is read
    /// from the installed app; unreadable means unknown.
    pub installed_version: Option<Version>,
    pub base_url: String,
    pub keys: Vec<PublicKey>,
    /// HTTP client; `None` builds the HTTPS-only client. Tests pass a plain
    /// client for the local fake server.
    pub client: Option<reqwest::Client>,
    /// Test hook: `(from, to)` replaces a leading `from` in the package URLs
    /// of the manifest with `to`. The manifest format only allows `https`
    /// URLs, so tests point them at a plain local server this way.
    /// Production leaves it `None`.
    pub url_prefix_map: Option<(String, String)>,
}

impl InstallOptions {
    /// Production settings: the built-in server address and trusted keys.
    pub fn production(dest: PathBuf, channel: Channel) -> Self {
        Self {
            dest,
            channel,
            staging_base: None,
            force: false,
            verify_signature: false,
            installed_version: None,
            base_url: UPDATE_BASE_URL.to_owned(),
            keys: TRUSTED_KEYS.to_vec(),
            client: None,
            url_prefix_map: None,
        }
    }
}

/// What a finished install did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallReport {
    pub version: Version,
    pub app_path: PathBuf,
    /// True when an earlier app was replaced.
    pub replaced_existing: bool,
}

/// Human name of a kind, for progress lines.
pub fn kind_name(kind: FileKind) -> &'static str {
    match kind {
        FileKind::App => "app",
        FileKind::Engine => "engine",
    }
}

/// Reads `CFBundleShortVersionString` from `<app>/Contents/Info.plist`.
/// Anything unreadable gives `None`.
pub fn read_bundle_version(app: &Path) -> Option<Version> {
    let value = plist::Value::from_file(app.join("Contents").join("Info.plist")).ok()?;
    let text = value
        .as_dictionary()?
        .get("CFBundleShortVersionString")?
        .as_string()?;
    Version::parse(text).ok()
}

/// Removes the working folder on drop. It only ever holds the folder this run
/// created itself.
struct WorkDir(PathBuf);

impl WorkDir {
    fn create(base: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        std::fs::create_dir_all(base)?;
        loop {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("installer-{}-{nanos:x}-{n}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Runs the whole install; see the module docs.
///
/// # Errors
/// [`InstallError`]. [`InstallError::NotNewer`] means nothing was changed.
pub async fn install(
    opts: &InstallOptions,
    progress: &dyn Fn(Progress),
) -> Result<InstallReport, InstallError> {
    let dest = std::path::absolute(&opts.dest)?;
    let staging_base = match &opts.staging_base {
        Some(base) => std::path::absolute(base)?,
        None => std::env::temp_dir(),
    };

    progress(Progress::Fetching);
    swap::recover_leftovers(&dest)?;
    let client = match &opts.client {
        Some(client) => client.clone(),
        None => build_client()?,
    };
    let manifest = fetch_manifest_from(&client, &opts.base_url, opts.channel, &opts.keys).await?;
    let mut app_entry = manifest
        .file(FileKind::App)
        .ok_or(InstallError::MissingKind("app"))?
        .clone();
    let mut engine_entry = manifest
        .file(FileKind::Engine)
        .ok_or(InstallError::MissingKind("engine"))?
        .clone();
    if let Some((from, to)) = &opts.url_prefix_map {
        for entry in [&mut app_entry, &mut engine_entry] {
            if let Some(rest) = entry.url.strip_prefix(from.as_str()) {
                entry.url = format!("{to}{rest}");
            }
        }
    }

    let live = dest.join(APP_BUNDLE_NAME);
    let had_live = std::fs::symlink_metadata(&live).is_ok();
    let installed = opts
        .installed_version
        .or_else(|| had_live.then(|| read_bundle_version(&live)).flatten());
    if !opts.force
        && let Some(installed) = installed
        && !manifest.is_newer_than(&installed)
    {
        return Err(InstallError::NotNewer {
            installed,
            available: manifest.version,
        });
    }

    let work = WorkDir::create(&staging_base)?;
    let downloads = work.0.join("downloads");
    progress(Progress::Downloading(FileKind::App));
    let app_zip = download_file(&client, &app_entry, &downloads).await?;
    progress(Progress::Downloading(FileKind::Engine));
    let engine_zip = download_file(&client, &engine_entry, &downloads).await?;

    progress(Progress::Unpacking(FileKind::App));
    let app = unpack::unpack(&app_zip, &work.0.join("app"), APP_BUNDLE_NAME)?;
    progress(Progress::Unpacking(FileKind::Engine));
    let framework = unpack::unpack(&engine_zip, &work.0.join("engine"), ENGINE_FRAMEWORK_NAME)?;
    unpack::assemble(&app, &framework)?;
    if opts.verify_signature {
        verify_code_signature(&app)?;
    }

    progress(Progress::Installing);
    swap::swap_into_place(&dest, &app, &|_| Ok(()))?;
    progress(Progress::Done(manifest.version));
    Ok(InstallReport {
        version: manifest.version,
        app_path: live,
        replaced_existing: had_live,
    })
}

fn verify_code_signature(app: &Path) -> Result<(), InstallError> {
    use std::ffi::OsStr;
    let result = unpack::run_tool(
        "codesign",
        "/usr/bin/codesign",
        &[
            OsStr::new("--verify"),
            OsStr::new("--deep"),
            OsStr::new("--strict"),
            app.as_os_str(),
        ],
    );
    match result {
        Ok(_) => Ok(()),
        Err(InstallError::ToolFailed { .. }) => Err(InstallError::SignatureCheckFailed),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests;
