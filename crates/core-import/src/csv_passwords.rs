//! Password CSV exports of Chrome, Edge, Brave, Safari (Passwords app) and Firefox.
//!
//! Columns are found by header name, case-insensitively:
//! `url` (also `origin`, `website`), `username` (also `login`, `user`) and
//! `password`. Other columns (`name`, `note`, `OTPAuth`, ...) are ignored.

use std::path::Path;

use crate::{ImportError, Imported, ImportedLogin, web_url};

/// Largest CSV file read, in bytes.
const MAX_BYTES: u64 = 64 * 1024 * 1024;

fn column(headers: &csv::StringRecord, names: &[&str]) -> Option<usize> {
    headers.iter().position(|h| {
        let h = h.trim().trim_start_matches('\u{feff}');
        names.iter().any(|n| h.eq_ignore_ascii_case(n))
    })
}

/// Reads the logins of the CSV file at `path`. Rows without a web address or
/// without a password are skipped and counted.
pub(crate) fn logins(path: &Path) -> Result<Imported<ImportedLogin>, ImportError> {
    let file = std::fs::File::open(path).map_err(|e| csv_io_error(&e, path))?;
    let len = file.metadata().map_or(0, |m| m.len());
    if len > MAX_BYTES {
        return Err(ImportError::Format("the CSV file is too large".into()));
    }
    parse(file)
}

fn csv_io_error(err: &std::io::Error, path: &Path) -> ImportError {
    // A file the user chose is not protected by Full Disk Access.
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        ImportError::Io("permission denied".into())
    } else {
        crate::io_error(err, path)
    }
}

pub(crate) fn parse(input: impl std::io::Read) -> Result<Imported<ImportedLogin>, ImportError> {
    let mut reader = csv::ReaderBuilder::new()
        .flexible(true)
        .trim(csv::Trim::None)
        .from_reader(input);
    let headers = reader
        .headers()
        .map_err(|e| ImportError::Format(format!("CSV header: {e}")))?
        .clone();
    let (Some(url_col), Some(pass_col)) = (
        column(&headers, &["url", "origin", "website", "login_uri"]),
        column(&headers, &["password", "login_password"]),
    ) else {
        return Err(ImportError::Format(
            "the CSV file needs url and password columns".into(),
        ));
    };
    let user_col = column(&headers, &["username", "login", "user", "login_username"]);
    let mut out = Imported::default();
    let mut record = csv::StringRecord::new();
    loop {
        match reader.read_record(&mut record) {
            Ok(false) => break,
            Ok(true) => {}
            Err(_) => {
                out.skipped += 1;
                continue;
            }
        }
        let password = record.get(pass_col).unwrap_or("");
        let url = record.get(url_col).and_then(web_url);
        match url {
            Some(url) if !password.is_empty() => out.items.push(ImportedLogin {
                url,
                username: user_col
                    .and_then(|c| record.get(c))
                    .unwrap_or("")
                    .to_owned(),
                password: password.to_owned(),
            }),
            _ => out.skipped += 1,
        }
    }
    Ok(out)
}
