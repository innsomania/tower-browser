//! Browser profiles: a small on-disk registry and throw-away private profiles.
//!
//! Each profile owns a folder `<root>/profiles/<id>`; the registry itself is
//! the plain text file `<root>/profiles.txt`. Private profiles live in a
//! temporary directory that is removed when the value is dropped.
//!
//! This crate stores only profile names and creation times. It collects no
//! telemetry and sends nothing anywhere.

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::fs;
use std::hash::{Hash, Hasher};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use engine_api::brand;
use thiserror::Error;

/// Registry file name inside the root directory.
const REGISTRY_FILE: &str = "profiles.txt";
/// Temporary file used for atomic registry writes.
const REGISTRY_TMP: &str = "profiles.txt.tmp";
/// Folder inside the root that holds the profile folders.
const PROFILES_DIR: &str = "profiles";
/// Prefix of the first registry line.
const DEFAULT_PREFIX: &str = "default=";
/// Longest profile name in characters.
const MAX_NAME_CHARS: usize = 64;
/// Name of the profile created by [`ProfileRegistry::ensure_default`].
const DEFAULT_NAME: &str = "Default";
/// Prefix of private profile directories.
const PRIVATE_PREFIX: &str = "tower-private-";
/// Prefix used before the product rename; only cleaned up, never created.
const LEGACY_PRIVATE_PREFIX: &str = "oxira-private-";
/// Former app names, newest first. Each is both the data folder name (only moved
/// away, never created) and the process name of that app.
const LEGACY_NAMES: [&str; 2] = ["Tower", "Oxira"];

/// Errors from profile operations.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum ProfileError {
    /// The profile name breaks the name rules.
    #[error("invalid profile name: {reason}")]
    InvalidName {
        /// What is wrong with the name.
        reason: &'static str,
    },
    /// Another profile already has this name (compared case-insensitively).
    #[error("a profile named {0:?} already exists")]
    DuplicateName(String),
    /// No profile has this id.
    #[error("no profile with id {0}")]
    NotFound(String),
    /// The default profile cannot be deleted while other profiles exist.
    #[error("the default profile cannot be deleted while other profiles exist")]
    CannotDeleteDefault,
    /// A filesystem operation failed.
    #[error("{op} {path}: {source}")]
    Io {
        /// What was being done.
        op: &'static str,
        /// The path involved.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
}

fn io_err(op: &'static str, path: &Path) -> impl FnOnce(io::Error) -> ProfileError {
    let path = path.to_path_buf();
    move |source| ProfileError::Io { op, path, source }
}

/// Stable profile identifier, also the folder name. It never changes on rename.
///
/// Format: `p-` followed by 16 lowercase hex digits. The digits come from a
/// hash of the current time in nanoseconds, the process id and a
/// process-wide counter; the registry also retries until the id is unused.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ProfileId(String);

impl ProfileId {
    /// Generates a new id (not checked against any registry).
    fn generate() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mut hasher = DefaultHasher::new();
        nanos.hash(&mut hasher);
        std::process::id().hash(&mut hasher);
        COUNTER.fetch_add(1, Ordering::Relaxed).hash(&mut hasher);
        Self(format!("p-{:016x}", hasher.finish()))
    }

    /// Parses an id; returns `None` unless it matches `p-<16 lowercase hex>`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let hex = text.strip_prefix("p-")?;
        let ok = hex.len() == 16 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        ok.then(|| Self(text.to_string()))
    }

    /// The id as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ProfileId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// One registered profile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Profile {
    /// Stable id and folder name.
    pub id: ProfileId,
    /// Display name.
    pub name: String,
    /// Creation time in milliseconds since the Unix epoch.
    pub created_ms: u64,
}

/// Trims and validates a profile name.
fn validate_name(name: &str) -> Result<String, ProfileError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(ProfileError::InvalidName { reason: "empty" });
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err(ProfileError::InvalidName {
            reason: "longer than 64 characters",
        });
    }
    if name
        .chars()
        .any(|c| c.is_control() || c == '\u{2028}' || c == '\u{2029}')
    {
        return Err(ProfileError::InvalidName {
            reason: "contains a control character, tab or line break",
        });
    }
    Ok(name.to_string())
}

/// The registry of profiles stored under one root directory.
#[derive(Debug)]
pub struct ProfileRegistry {
    root: PathBuf,
    profiles: Vec<Profile>,
    default: Option<ProfileId>,
}

impl ProfileRegistry {
    /// Opens the registry under `root` (the app data directory).
    ///
    /// A missing file is an empty registry. Corrupt lines are skipped and
    /// reported on stderr. Nothing is created on disk until a change is made.
    ///
    /// # Errors
    /// Returns [`ProfileError::Io`] if the file exists but cannot be read.
    pub fn open(root: PathBuf) -> Result<Self, ProfileError> {
        let file = root.join(REGISTRY_FILE);
        let text = match fs::read(&file) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(io_err("read", &file)(e)),
        };
        let mut profiles: Vec<Profile> = Vec::new();
        let mut default = None;
        for (n, line) in text.lines().enumerate() {
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix(DEFAULT_PREFIX) {
                if default.is_none() {
                    default = ProfileId::parse(rest);
                }
                continue;
            }
            match Self::parse_line(line, &profiles) {
                Some(p) => profiles.push(p),
                None => eprintln!(
                    "tower: skipping corrupt line {} in {}",
                    n + 1,
                    file.display()
                ),
            }
        }
        profiles.sort_by_key(|p| p.created_ms);
        if !default
            .as_ref()
            .is_some_and(|d| profiles.iter().any(|p| &p.id == d))
        {
            default = profiles.first().map(|p| p.id.clone());
        }
        Ok(Self {
            root,
            profiles,
            default,
        })
    }

    /// Parses `id<TAB>created_ms<TAB>name`; `None` for any problem or clash.
    fn parse_line(line: &str, existing: &[Profile]) -> Option<Profile> {
        let mut parts = line.splitn(3, '\t');
        let id = ProfileId::parse(parts.next()?)?;
        let created_ms = parts.next()?.parse::<u64>().ok()?;
        let name = validate_name(parts.next()?).ok()?;
        let lower = name.to_lowercase();
        if existing
            .iter()
            .any(|p| p.id == id || p.name.to_lowercase() == lower)
        {
            return None;
        }
        Some(Profile {
            id,
            name,
            created_ms,
        })
    }

    /// Writes the registry atomically (temp file, then rename).
    fn save(&self) -> Result<(), ProfileError> {
        let mut out = format!(
            "{DEFAULT_PREFIX}{}\n",
            self.default.as_ref().map_or("", ProfileId::as_str)
        );
        for p in &self.profiles {
            out.push_str(&format!("{}\t{}\t{}\n", p.id, p.created_ms, p.name));
        }
        fs::create_dir_all(&self.root).map_err(io_err("create", &self.root))?;
        let tmp = self.root.join(REGISTRY_TMP);
        let target = self.root.join(REGISTRY_FILE);
        let write = || -> io::Result<()> {
            let mut f = fs::File::create(&tmp)?;
            f.write_all(out.as_bytes())?;
            f.sync_all()?;
            fs::rename(&tmp, &target)
        };
        write().map_err(|e| {
            let _ = fs::remove_file(&tmp);
            io_err("write", &target)(e)
        })
    }

    /// All profiles, sorted by creation time.
    #[must_use]
    pub fn list(&self) -> Vec<Profile> {
        self.profiles.clone()
    }

    fn unique_name(&self, name: &str, except: Option<&ProfileId>) -> Result<String, ProfileError> {
        let name = validate_name(name)?;
        let lower = name.to_lowercase();
        if self
            .profiles
            .iter()
            .any(|p| Some(&p.id) != except && p.name.to_lowercase() == lower)
        {
            return Err(ProfileError::DuplicateName(name));
        }
        Ok(name)
    }

    /// Creates a profile and its folder. The first profile becomes the default.
    ///
    /// # Errors
    /// [`ProfileError::InvalidName`], [`ProfileError::DuplicateName`] or
    /// [`ProfileError::Io`].
    pub fn create(&mut self, name: &str, now_ms: u64) -> Result<Profile, ProfileError> {
        let name = self.unique_name(name, None)?;
        let mut id = ProfileId::generate();
        while self.profiles.iter().any(|p| p.id == id) || self.path(&id).exists() {
            id = ProfileId::generate();
        }
        let dir = self.path(&id);
        fs::create_dir_all(&dir).map_err(io_err("create", &dir))?;
        let profile = Profile {
            id,
            name,
            created_ms: now_ms,
        };
        let old_default = self.default.clone();
        self.profiles.push(profile.clone());
        self.profiles.sort_by_key(|p| p.created_ms);
        if self.default.is_none() {
            self.default = Some(profile.id.clone());
        }
        if let Err(e) = self.save() {
            self.profiles.retain(|p| p.id != profile.id);
            self.default = old_default;
            let _ = fs::remove_dir_all(&dir);
            return Err(e);
        }
        Ok(profile)
    }

    /// Renames a profile. The folder does not move.
    ///
    /// # Errors
    /// [`ProfileError::NotFound`], name errors, or [`ProfileError::Io`].
    pub fn rename(&mut self, id: &ProfileId, new_name: &str) -> Result<(), ProfileError> {
        let idx = self.index_of(id)?;
        let name = self.unique_name(new_name, Some(id))?;
        let old = std::mem::replace(&mut self.profiles[idx].name, name);
        if let Err(e) = self.save() {
            self.profiles[idx].name = old;
            return Err(e);
        }
        Ok(())
    }

    /// Deletes a profile and its folder.
    ///
    /// The default profile can be deleted only when it is the last profile;
    /// the registry is then empty.
    ///
    /// # Errors
    /// [`ProfileError::NotFound`], [`ProfileError::CannotDeleteDefault`] or
    /// [`ProfileError::Io`].
    pub fn delete(&mut self, id: &ProfileId) -> Result<(), ProfileError> {
        let idx = self.index_of(id)?;
        let is_default = self.default.as_ref() == Some(id);
        if is_default && self.profiles.len() > 1 {
            return Err(ProfileError::CannotDeleteDefault);
        }
        let dir = self.path(id);
        match fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(io_err("remove", &dir)(e)),
        }
        let removed = self.profiles.remove(idx);
        let old_default = self.default.clone();
        if is_default {
            self.default = None;
        }
        if let Err(e) = self.save() {
            self.profiles.insert(idx, removed);
            self.default = old_default;
            return Err(e);
        }
        Ok(())
    }

    /// The default profile, if any.
    #[must_use]
    pub fn default_profile(&self) -> Option<Profile> {
        let id = self.default.as_ref()?;
        self.profiles.iter().find(|p| &p.id == id).cloned()
    }

    /// Makes `id` the default profile.
    ///
    /// # Errors
    /// [`ProfileError::NotFound`] or [`ProfileError::Io`].
    pub fn set_default(&mut self, id: &ProfileId) -> Result<(), ProfileError> {
        self.index_of(id)?;
        let old = self.default.replace(id.clone());
        if let Err(e) = self.save() {
            self.default = old;
            return Err(e);
        }
        Ok(())
    }

    /// Returns the default profile, creating one named "Default" when the
    /// registry is empty.
    ///
    /// # Errors
    /// [`ProfileError::Io`] if creating the profile fails.
    pub fn ensure_default(&mut self, now_ms: u64) -> Result<Profile, ProfileError> {
        if let Some(p) = self.default_profile() {
            return Ok(p);
        }
        self.create(DEFAULT_NAME, now_ms)
    }

    /// The folder of a profile (it is not checked for existence).
    #[must_use]
    pub fn path(&self, id: &ProfileId) -> PathBuf {
        self.root.join(PROFILES_DIR).join(id.as_str())
    }

    /// Finds a profile by name, ignoring case.
    #[must_use]
    pub fn find_by_name(&self, name: &str) -> Option<Profile> {
        let lower = name.trim().to_lowercase();
        self.profiles
            .iter()
            .find(|p| p.name.to_lowercase() == lower)
            .cloned()
    }

    fn index_of(&self, id: &ProfileId) -> Result<usize, ProfileError> {
        self.profiles
            .iter()
            .position(|p| &p.id == id)
            .ok_or_else(|| ProfileError::NotFound(id.to_string()))
    }
}

/// The default app data directory: `$HOME/Library/Application Support/Tower Browser`
/// on macOS. Returns `None` elsewhere or when `HOME` is unset or empty.
/// The directory is never created here.
#[must_use]
pub fn default_root() -> Option<PathBuf> {
    application_support().map(|dir| dir.join(brand::PRODUCT_NAME))
}

/// `$HOME/Library/Application Support` on macOS, under the same rules as
/// [`default_root`].
fn application_support() -> Option<PathBuf> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let home = std::env::var_os("HOME").filter(|h| !h.is_empty())?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support"),
    )
}

/// What [`migrate_legacy_root`] did.
#[derive(Debug)]
pub enum Migration {
    /// The old folder now has the new name.
    Moved,
    /// The new folder already exists, or there is no old folder.
    NothingToDo,
    /// The folder should move, but the old app is (or may be) running.
    OldAppRunning,
    /// Checking or renaming failed; the old folder is untouched.
    Failed(io::Error),
}

/// Renames the data folder `old` to `new` when `new` does not exist, `old` is
/// a folder and the old app is not running. It never merges, overwrites,
/// copies or deletes, so a second run does nothing. `old_app_running` is only
/// asked when there is something to move.
pub fn migrate_legacy_root(
    new: &Path,
    old: &Path,
    old_app_running: impl FnOnce() -> bool,
) -> Migration {
    // `symlink_metadata`: even a dangling link at `new` counts as existing.
    match fs::symlink_metadata(new) {
        Ok(_) => return Migration::NothingToDo,
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Migration::Failed(e),
        Err(_) => {}
    }
    match fs::metadata(old) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Migration::NothingToDo,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Migration::NothingToDo,
        Err(e) => return Migration::Failed(e),
    }
    if old_app_running() {
        return Migration::OldAppRunning;
    }
    match fs::rename(old, new) {
        Ok(()) => Migration::Moved,
        Err(e) => Migration::Failed(e),
    }
}

/// Moves the data folder of the first former name in [`LEGACY_NAMES`] that has
/// one in `support` to `new`, by the rules of [`migrate_legacy_root`]. Returns
/// that name and the outcome, or `None` when there was nothing to do. A folder
/// that cannot move (old app running, error) ends the search, so an older
/// folder never takes the place of a newer one.
fn migrate_first_legacy_root(
    new: &Path,
    support: &Path,
    mut old_app_running: impl FnMut(&str) -> bool,
) -> Option<(&'static str, Migration)> {
    for name in LEGACY_NAMES {
        let old = support.join(name);
        match migrate_legacy_root(new, &old, || old_app_running(name)) {
            Migration::NothingToDo => {}
            done => return Some((name, done)),
        }
    }
    None
}

/// Moves the data folder from before a product rename to [`default_root`]
/// (see [`migrate_legacy_root`]; "Tower" is tried before "Oxira") and logs the
/// outcome to stderr. Call it at startup, before the profile registry under the
/// default root is opened.
pub fn migrate_default_root() {
    let Some(dir) = application_support() else {
        return;
    };
    let new = dir.join(brand::PRODUCT_NAME);
    let Some((name, done)) = migrate_first_legacy_root(&new, &dir, legacy_app_running) else {
        return;
    };
    let old = dir.join(name);
    match done {
        Migration::Moved => eprintln!("tower: moved old {name} data to {}", new.display()),
        Migration::NothingToDo => {}
        Migration::OldAppRunning => eprintln!(
            "tower: old {name} data not moved: {name} is running or could not be checked ({})",
            old.display()
        ),
        Migration::Failed(e) => eprintln!(
            "tower: old {name} data not moved from {}: {e}",
            old.display()
        ),
    }
}

/// Whether the app with the former name `name` is running. Any doubt counts
/// as running.
fn legacy_app_running(name: &str) -> bool {
    // `-a`: also match when the old app is an ancestor (it started this one).
    let status = Command::new("/usr/bin/pgrep")
        .args(["-a", "-x", name])
        .output()
        .map(|out| out.status.code());
    // pgrep exits with 1 only when nothing matched.
    !matches!(status, Ok(Some(1)))
}

/// A private profile: a fresh temporary directory removed on drop.
///
/// A crash or kill can leave the directory behind; call
/// [`cleanup_stale_private_dirs`] at startup to remove such leftovers.
#[derive(Debug)]
pub struct PrivateProfile {
    dir: PathBuf,
}

impl PrivateProfile {
    /// Creates `tower-private-<pid>-<n>` under the system temp directory
    /// (mode 0700 on unix).
    ///
    /// # Errors
    /// [`ProfileError::Io`] if no directory could be created.
    pub fn new() -> Result<Self, ProfileError> {
        Self::new_in(&std::env::temp_dir())
    }

    fn new_in(base: &Path) -> Result<Self, ProfileError> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let pid = std::process::id();
        let mut last = None;
        for _ in 0..1000 {
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("{PRIVATE_PREFIX}{pid}-{n}"));
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            match builder.create(&dir) {
                Ok(()) => return Ok(Self { dir }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last = Some((dir, e)),
                Err(e) => return Err(io_err("create", &dir)(e)),
            }
        }
        let (dir, e) = last.unwrap_or_else(|| {
            (
                base.to_path_buf(),
                io::Error::new(io::ErrorKind::AlreadyExists, "no free name"),
            )
        });
        Err(io_err("create", &dir)(e))
    }

    /// The directory of this private profile.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.dir
    }
}

impl Drop for PrivateProfile {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Removes `tower-private-*` directories (and `oxira-private-*` leftovers from
/// before the rename) in the temp directory whose process is no longer running. Returns how many were removed.
pub fn cleanup_stale_private_dirs() -> usize {
    cleanup_stale_in(&std::env::temp_dir(), std::process::id())
}

fn cleanup_stale_in(base: &Path, current_pid: u32) -> usize {
    let Ok(entries) = fs::read_dir(base) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(rest) = name.to_str().and_then(|n| {
            n.strip_prefix(PRIVATE_PREFIX)
                .or_else(|| n.strip_prefix(LEGACY_PRIVATE_PREFIX))
        }) else {
            continue;
        };
        let Some(pid) = rest.split('-').next().and_then(|p| p.parse::<u32>().ok()) else {
            continue;
        };
        if pid != current_pid && pid_is_dead(pid) && fs::remove_dir_all(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// True only when `kill -0` clearly says the process does not exist.
/// Any doubt (spawn failure, other error, permission) counts as alive.
fn pid_is_dead(pid: u32) -> bool {
    if pid == 0 || i32::try_from(pid).is_err() {
        return false;
    }
    match Command::new("kill").arg("-0").arg(pid.to_string()).output() {
        Ok(out) if !out.status.success() => String::from_utf8_lossy(&out.stderr)
            .to_lowercase()
            .contains("no such process"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static N: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "tower-test-profiles-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn open(t: &TestDir) -> ProfileRegistry {
        ProfileRegistry::open(t.0.join("root")).unwrap()
    }

    #[test]
    fn create_two_profiles() {
        let t = TestDir::new();
        let mut r = open(&t);
        assert!(r.list().is_empty());
        let b = r.create("Work", 200).unwrap();
        let a = r.create("Home", 100).unwrap();
        assert_eq!(r.default_profile().unwrap().id, b.id);
        let names: Vec<_> = r.list().into_iter().map(|p| p.name).collect();
        assert_eq!(names, ["Home", "Work"]);
        assert!(r.path(&a.id).is_dir());
        assert!(r.path(&b.id).is_dir());
        assert!(a.id.as_str().starts_with("p-") && a.id.as_str().len() == 18);
        assert_ne!(a.id, b.id);
    }

    #[test]
    fn duplicate_names_rejected_case_insensitively() {
        let t = TestDir::new();
        let mut r = open(&t);
        r.create("Work", 1).unwrap();
        assert!(matches!(
            r.create(" wORK ", 2),
            Err(ProfileError::DuplicateName(_))
        ));
        let other = r.create("Home", 3).unwrap();
        assert!(matches!(
            r.rename(&other.id, "WORK"),
            Err(ProfileError::DuplicateName(_))
        ));
        r.rename(&other.id, "HOME").unwrap();
    }

    #[test]
    fn invalid_names_rejected() {
        let t = TestDir::new();
        let mut r = open(&t);
        let long = "a".repeat(65);
        for bad in [
            "",
            "   ",
            long.as_str(),
            "a\tb",
            "a\nb",
            "a\u{7}b",
            "a\u{2028}b",
        ] {
            assert!(
                matches!(r.create(bad, 1), Err(ProfileError::InvalidName { .. })),
                "{bad:?}"
            );
        }
        r.create(&"a".repeat(64), 1).unwrap();
        assert!(!r.path(&r.list()[0].id).as_os_str().is_empty());
    }

    #[test]
    fn rename_keeps_id_and_folder() {
        let t = TestDir::new();
        let mut r = open(&t);
        let p = r.create("Work", 1).unwrap();
        r.rename(&p.id, "Office").unwrap();
        let q = r.find_by_name("office").unwrap();
        assert_eq!(q.id, p.id);
        assert!(r.path(&p.id).is_dir());
        assert!(r.find_by_name("Work").is_none());
    }

    #[test]
    fn delete_rules() {
        let t = TestDir::new();
        let mut r = open(&t);
        let a = r.create("A", 1).unwrap();
        let b = r.create("B", 2).unwrap();
        assert!(matches!(
            r.delete(&a.id),
            Err(ProfileError::CannotDeleteDefault)
        ));
        r.delete(&b.id).unwrap();
        assert!(!r.path(&b.id).exists());
        assert!(matches!(r.delete(&b.id), Err(ProfileError::NotFound(_))));
        r.delete(&a.id).unwrap();
        assert!(r.list().is_empty());
        assert!(r.default_profile().is_none());
        assert!(open(&t).list().is_empty());
    }

    #[test]
    fn set_default_works() {
        let t = TestDir::new();
        let mut r = open(&t);
        r.create("A", 1).unwrap();
        let b = r.create("B", 2).unwrap();
        r.set_default(&b.id).unwrap();
        assert_eq!(open(&t).default_profile().unwrap().id, b.id);
        let ghost = ProfileId::parse("p-0000000000000000").unwrap();
        assert!(matches!(
            r.set_default(&ghost),
            Err(ProfileError::NotFound(_))
        ));
    }

    #[test]
    fn ensure_default_creates_once() {
        let t = TestDir::new();
        let mut r = open(&t);
        let p = r.ensure_default(5).unwrap();
        assert_eq!(p.name, "Default");
        assert_eq!(r.ensure_default(9).unwrap().id, p.id);
        assert_eq!(r.list().len(), 1);
    }

    #[test]
    fn reopen_gives_same_state_and_skips_corrupt_lines() {
        let t = TestDir::new();
        let mut r = open(&t);
        r.create("A", 1).unwrap();
        let b = r.create("B", 2).unwrap();
        r.set_default(&b.id).unwrap();
        let again = open(&t);
        assert_eq!(again.list(), r.list());
        assert_eq!(again.default_profile(), r.default_profile());

        let file = t.0.join("root").join(REGISTRY_FILE);
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str("garbage\nbad-id\t1\tX\np-0123456789abcdef\tnotnum\tY\n");
        text.push_str("p-0123456789abcdef\t3\t\n../../etc\t3\tZ\n");
        text.push_str(&format!("{}\t4\tdup id\n", b.id));
        text.push_str("p-fedcba9876543210\t5\tb\n");
        fs::write(&file, text).unwrap();
        let third = open(&t);
        assert_eq!(third.list(), r.list());
    }

    #[test]
    fn missing_default_falls_back_to_oldest() {
        let t = TestDir::new();
        let mut r = open(&t);
        let a = r.create("A", 1).unwrap();
        r.create("B", 2).unwrap();
        let file = t.0.join("root").join(REGISTRY_FILE);
        let text = fs::read_to_string(&file).unwrap();
        let rest: Vec<_> = text.lines().skip(1).collect();
        fs::write(
            &file,
            format!("default=p-ffffffffffffffff\n{}\n", rest.join("\n")),
        )
        .unwrap();
        assert_eq!(open(&t).default_profile().unwrap().id, a.id);
    }

    #[test]
    fn private_profile_lifecycle() {
        let p = PrivateProfile::new().unwrap();
        let dir = p.path().to_path_buf();
        assert!(dir.is_dir());
        let name = dir.file_name().unwrap().to_str().unwrap().to_string();
        assert!(name.starts_with(&format!("{PRIVATE_PREFIX}{}-", std::process::id())));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&dir).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        fs::write(dir.join("f"), b"x").unwrap();
        drop(p);
        assert!(!dir.exists());
    }

    #[test]
    fn cleanup_also_removes_dead_legacy_dirs_by_the_same_rules() {
        let t = TestDir::new();
        let dead = t.0.join("oxira-private-999999-0");
        let me = t.0.join(format!("oxira-private-{}-0", std::process::id()));
        let junk = t.0.join("oxira-private-abc-0");
        for d in [&dead, &me, &junk] {
            fs::create_dir_all(d).unwrap();
        }
        let removed = cleanup_stale_in(&t.0, std::process::id());
        assert!(!dead.exists());
        assert!(me.exists() && junk.exists());
        assert_eq!(removed, 1);
    }

    #[test]
    fn cleanup_removes_only_dead_pid_dirs() {
        let t = TestDir::new();
        let dead = t.0.join("tower-private-999999-0");
        let me = t.0.join(format!("tower-private-{}-0", std::process::id()));
        let other = t.0.join("something-else");
        let junk = t.0.join("tower-private-abc-0");
        for d in [&dead, &me, &other, &junk] {
            fs::create_dir_all(d).unwrap();
        }
        let removed = cleanup_stale_in(&t.0, std::process::id());
        assert!(!dead.exists());
        assert!(me.exists() && other.exists() && junk.exists());
        assert_eq!(removed, 1);
    }

    #[test]
    fn legacy_root_moves_when_only_old_exists() {
        let t = TestDir::new();
        let (new, old) = (t.0.join("new"), t.0.join("old"));
        fs::create_dir_all(old.join("profiles")).unwrap();
        fs::write(old.join(REGISTRY_FILE), "data").unwrap();
        let done = migrate_legacy_root(&new, &old, || false);
        assert!(matches!(done, Migration::Moved), "{done:?}");
        assert!(!old.exists());
        assert!(new.join("profiles").is_dir());
        assert_eq!(fs::read_to_string(new.join(REGISTRY_FILE)).unwrap(), "data");
        let again = migrate_legacy_root(&new, &old, || false);
        assert!(matches!(again, Migration::NothingToDo), "{again:?}");
    }

    #[test]
    fn legacy_root_untouched_when_both_exist() {
        let t = TestDir::new();
        let (new, old) = (t.0.join("new"), t.0.join("old"));
        fs::create_dir_all(&new).unwrap();
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join("a"), "old").unwrap();
        let done = migrate_legacy_root(&new, &old, || false);
        assert!(matches!(done, Migration::NothingToDo), "{done:?}");
        assert_eq!(fs::read_to_string(old.join("a")).unwrap(), "old");
        assert_eq!(fs::read_dir(&new).unwrap().count(), 0);
    }

    #[test]
    fn legacy_root_nothing_to_do_without_old() {
        let t = TestDir::new();
        let (new, old) = (t.0.join("new"), t.0.join("old"));
        let done = migrate_legacy_root(&new, &old, || false);
        assert!(matches!(done, Migration::NothingToDo), "{done:?}");
        assert!(!new.exists());
        fs::create_dir_all(&new).unwrap();
        let done = migrate_legacy_root(&new, &old, || false);
        assert!(matches!(done, Migration::NothingToDo), "{done:?}");
        assert!(new.is_dir() && !old.exists());
    }

    #[test]
    fn legacy_root_stays_while_old_app_runs() {
        let t = TestDir::new();
        let (new, old) = (t.0.join("new"), t.0.join("old"));
        fs::create_dir_all(&old).unwrap();
        let done = migrate_legacy_root(&new, &old, || true);
        assert!(matches!(done, Migration::OldAppRunning), "{done:?}");
        assert!(old.is_dir() && !new.exists());
    }

    #[test]
    fn legacy_root_rename_error_keeps_old() {
        let t = TestDir::new();
        let old = t.0.join("old");
        fs::create_dir_all(&old).unwrap();
        // The parent of the target is missing, so the rename fails.
        let new = t.0.join("missing").join("new");
        let done = migrate_legacy_root(&new, &old, || false);
        assert!(matches!(done, Migration::Failed(_)), "{done:?}");
        assert!(old.is_dir());
    }

    #[test]
    fn the_tower_folder_moves_before_the_oxira_folder() {
        let t = TestDir::new();
        let new = t.0.join("Tower Browser");
        for name in ["Tower", "Oxira"] {
            fs::create_dir_all(t.0.join(name)).unwrap();
            fs::write(t.0.join(name).join(REGISTRY_FILE), name).unwrap();
        }
        let done = migrate_first_legacy_root(&new, &t.0, |_| false);
        assert!(
            matches!(done, Some(("Tower", Migration::Moved))),
            "{done:?}"
        );
        assert_eq!(
            fs::read_to_string(new.join(REGISTRY_FILE)).unwrap(),
            "Tower"
        );
        // The new folder is never overwritten by the older one.
        let again = migrate_first_legacy_root(&new, &t.0, |_| false);
        assert!(again.is_none(), "{again:?}");
        assert!(t.0.join("Oxira").is_dir());
    }

    #[test]
    fn the_oxira_folder_moves_when_there_is_no_tower_folder() {
        let t = TestDir::new();
        let new = t.0.join("Tower Browser");
        fs::create_dir_all(t.0.join("Oxira")).unwrap();
        let done = migrate_first_legacy_root(&new, &t.0, |_| false);
        assert!(
            matches!(done, Some(("Oxira", Migration::Moved))),
            "{done:?}"
        );
        assert!(new.is_dir() && !t.0.join("Oxira").exists());
    }

    #[test]
    fn a_running_tower_app_keeps_both_old_folders() {
        let t = TestDir::new();
        let new = t.0.join("Tower Browser");
        fs::create_dir_all(t.0.join("Tower")).unwrap();
        fs::create_dir_all(t.0.join("Oxira")).unwrap();
        let done = migrate_first_legacy_root(&new, &t.0, |name| name == "Tower");
        assert!(
            matches!(done, Some(("Tower", Migration::OldAppRunning))),
            "{done:?}"
        );
        assert!(!new.exists() && t.0.join("Tower").is_dir() && t.0.join("Oxira").is_dir());
    }
}
