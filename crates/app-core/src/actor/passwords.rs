//! Saved logins inside the actor.
//!
//! Passwords are encrypted with the key of the configured key store before
//! they reach storage (`core-passwords`), and the key is loaded lazily on the
//! first call that needs it. A plain password lives only in the request that
//! carries it and in the reply that returns it; it is never logged.

use core_passwords::{Key, open, origin_of, seal};
use engine_api::ViewId;

use super::Actor;
use crate::{AppError, LoginEntry, LoginSummary};

impl Actor {
    /// The password key, loaded from the key store on first use.
    fn password_key(&mut self) -> Result<Key, AppError> {
        if let Some(key) = &self.password_key {
            return Ok(key.clone());
        }
        let key = self.config.key_store.load_or_create_key()?;
        self.password_key = Some(key.clone());
        Ok(key)
    }

    /// Fails with an unknown-tab error when no window holds `view`.
    fn require_view(&self, view: ViewId) -> Result<(), AppError> {
        let id = core_tabs::TabId(view.0);
        if self.windows.tab(id).is_some() {
            Ok(())
        } else {
            Err(AppError::Tab(core_tabs::TabError::UnknownTab(id)))
        }
    }

    /// Saves (or replaces) a login. Returns `false` and writes nothing for a
    /// private or protected view, an address that is not a fillable origin,
    /// or an empty password.
    pub(super) fn save_login(
        &mut self,
        view: ViewId,
        url: &str,
        username: &str,
        password: &str,
    ) -> Result<bool, AppError> {
        self.require_view(view)?;
        if self.windows.is_private_view(view) || self.windows.is_protected_view(view) {
            return Ok(false);
        }
        let Some(origin) = origin_of(url) else {
            return Ok(false);
        };
        if password.is_empty() {
            return Ok(false);
        }
        let key = self.password_key()?;
        let sealed = seal(&key, password.as_bytes())?;
        let now = (self.config.clock)();
        self.storage.save_login(&origin, username, &sealed, now)?;
        Ok(true)
    }

    /// The saved user names for the page at `url`. Protected views get an
    /// empty list; a private view may read. Rows that do not decrypt with the
    /// current key are skipped and noted without their content. The key is
    /// not loaded when the origin has no rows.
    pub(super) fn logins_for(
        &mut self,
        view: ViewId,
        url: &str,
    ) -> Result<Vec<LoginEntry>, AppError> {
        self.require_view(view)?;
        if self.windows.is_protected_view(view) {
            return Ok(Vec::new());
        }
        let Some(origin) = origin_of(url) else {
            return Ok(Vec::new());
        };
        let rows = self.storage.logins_for_origin(&origin)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let key = self.password_key()?;
        let mut entries = Vec::new();
        for row in rows {
            if open(&key, &row.password).is_ok() {
                entries.push(LoginEntry {
                    id: row.id,
                    username: row.username,
                });
            } else {
                eprintln!("oxira: saved login {} cannot be decrypted; skipped", row.id);
            }
        }
        Ok(entries)
    }

    /// The password of login `id`, only when it was saved for the origin of
    /// `url`. Protected views get `None`. Marks the login as used.
    pub(super) fn login_password(
        &mut self,
        view: ViewId,
        id: i64,
        url: &str,
    ) -> Result<Option<String>, AppError> {
        self.require_view(view)?;
        if self.windows.is_protected_view(view) {
            return Ok(None);
        }
        let Some(origin) = origin_of(url) else {
            return Ok(None);
        };
        let Some(row) = self.storage.login_by_id(id)? else {
            return Ok(None);
        };
        if row.origin != origin {
            return Ok(None);
        }
        let key = self.password_key()?;
        let Ok(bytes) = open(&key, &row.password) else {
            eprintln!("oxira: saved login {id} cannot be decrypted; skipped");
            return Ok(None);
        };
        let Ok(password) = String::from_utf8(bytes) else {
            eprintln!("oxira: saved login {id} is not text; skipped");
            return Ok(None);
        };
        let now = (self.config.clock)();
        self.storage.touch_login(id, now)?;
        Ok(Some(password))
    }

    /// Every saved login without its password, newest first.
    pub(super) fn saved_logins(&self) -> Result<Vec<LoginSummary>, AppError> {
        Ok(self
            .storage
            .all_logins()?
            .into_iter()
            .map(|r| LoginSummary {
                id: r.id,
                origin: r.origin,
                username: r.username,
            })
            .collect())
    }
}
