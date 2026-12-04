//! The database file of a profile folder, and its rename from the old name.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Database file name inside a profile folder.
const DB_FILE: &str = "tower.db";
/// Database file name from before the product rename; only renamed away.
const LEGACY_DB_FILE: &str = "oxira.db";
/// `SQLite` side files, then the database itself (the empty suffix). The order
/// matters: see [`prepare`].
const RENAME_ORDER: [&str; 3] = ["-wal", "-shm", ""];

/// Returns the database path of `profile_dir`, first renaming a database from
/// before the product rename (with its `-wal` and `-shm` files) if there is no
/// database under the new name. Nothing is overwritten or deleted.
///
/// The side files are renamed first and the database last, so after a crash or
/// error in the middle the old database name still exists and the next call
/// finishes the job. The database must not be opened in between, so callers
/// stop on an error.
///
/// # Errors
/// A failed check or rename, or a side file that exists under both names.
pub(crate) fn prepare(profile_dir: &Path) -> io::Result<PathBuf> {
    let new = profile_dir.join(DB_FILE);
    let old = profile_dir.join(LEGACY_DB_FILE);
    if exists(&new)? || !exists(&old)? {
        return Ok(new);
    }
    for suffix in RENAME_ORDER {
        let from = profile_dir.join(format!("{LEGACY_DB_FILE}{suffix}"));
        if !exists(&from)? {
            continue;
        }
        let to = profile_dir.join(format!("{DB_FILE}{suffix}"));
        if exists(&to)? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} and {} both exist", from.display(), to.display()),
            ));
        }
        fs::rename(&from, &to)?;
    }
    Ok(new)
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("tower-profile-db-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str) {
            fs::write(self.0.join(name), name).unwrap();
        }

        fn files(&self) -> Vec<(String, String)> {
            let mut found: Vec<_> = fs::read_dir(&self.0)
                .unwrap()
                .map(|e| {
                    let e = e.unwrap();
                    (
                        e.file_name().into_string().unwrap(),
                        fs::read_to_string(e.path()).unwrap(),
                    )
                })
                .collect();
            found.sort();
            found
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    const MOVED: [(&str, &str); 3] = [
        ("tower.db", "oxira.db"),
        ("tower.db-shm", "oxira.db-shm"),
        ("tower.db-wal", "oxira.db-wal"),
    ];

    #[test]
    fn database_and_side_files_are_renamed_once() {
        let dir = TestDir::new("all");
        for name in ["oxira.db", "oxira.db-wal", "oxira.db-shm"] {
            dir.write(name);
        }
        assert_eq!(prepare(&dir.0).unwrap(), dir.0.join("tower.db"));
        assert_eq!(dir.files(), pairs(&MOVED));
        prepare(&dir.0).unwrap();
        assert_eq!(dir.files(), pairs(&MOVED));
    }

    #[test]
    fn interrupted_rename_is_finished() {
        let dir = TestDir::new("partial");
        dir.write("oxira.db");
        dir.write("oxira.db-shm");
        // The write-ahead log was already renamed before the interruption.
        fs::write(dir.0.join("tower.db-wal"), "oxira.db-wal").unwrap();
        prepare(&dir.0).unwrap();
        assert_eq!(dir.files(), pairs(&MOVED));
    }

    #[test]
    fn nothing_is_overwritten() {
        let dir = TestDir::new("both");
        dir.write("oxira.db");
        dir.write("tower.db");
        prepare(&dir.0).unwrap();
        assert_eq!(
            dir.files(),
            pairs(&[("oxira.db", "oxira.db"), ("tower.db", "tower.db")])
        );
    }

    #[test]
    fn side_file_under_both_names_is_an_error() {
        let dir = TestDir::new("clash");
        for name in ["oxira.db", "oxira.db-wal", "tower.db-wal"] {
            dir.write(name);
        }
        assert!(prepare(&dir.0).is_err());
        assert_eq!(dir.files().len(), 3);
        assert!(!dir.0.join("tower.db").exists());
    }

    #[test]
    fn empty_folder_stays_empty() {
        let dir = TestDir::new("empty");
        assert_eq!(prepare(&dir.0).unwrap(), dir.0.join(DB_FILE));
        assert!(dir.files().is_empty());
        assert!(DB_FILE.starts_with(engine_api::brand::ID));
    }
}
