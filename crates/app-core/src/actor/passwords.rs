//! Saved logins inside the actor.
//!
//! Passwords are encrypted with the key of the configured key store before
//! they reach storage (`core-passwords`), and the key is loaded lazily on the
//! first call that needs it. A plain password lives only in the request that
//! carries it and in the reply that returns it; it is never logged.

use std::collections::HashSet;

use core_passwords::{Key, open, origin_of, seal};
use core_storage::Storage;
use core_tabs::TabId;
use engine_api::{EngineCommand, Secret, Url, ViewId};
use zeroize::Zeroize;

use super::Actor;
use crate::{AppError, LoginEntry, LoginOffer, LoginSummary};

/// A submitted login waiting for the user's "Save". The password lives only
/// here, in memory, and is overwritten when this is dropped (see [`Secret`]).
pub(super) struct PendingLogin {
    origin: String,
    username: String,
    password: Secret,
    update: bool,
}

impl PendingLogin {
    /// What the tab shows about it: never the password.
    pub(super) fn offer(&self) -> LoginOffer {
        LoginOffer {
            origin: self.origin.clone(),
            username: self.username.clone(),
            update: self.update,
        }
    }
}

/// The origins that have a saved login (no key needed). A read error means none.
pub(super) fn login_origins_of(storage: &Storage) -> HashSet<String> {
    storage
        .all_logins()
        .unwrap_or_default()
        .into_iter()
        .map(|r| r.origin)
        .collect()
}

impl Actor {
    /// The password key, loaded from the key store on first use.
    pub(super) fn password_key(&mut self) -> Result<Key, AppError> {
        if let Some(key) = &self.password_key {
            return Ok(key.clone());
        }
        let key = self.config.key_store.load_or_create_key()?;
        self.password_key = Some(key.clone());
        Ok(key)
    }

    /// Fails with an unknown-tab error when no window holds `view`.
    pub(super) fn require_view(&self, view: ViewId) -> Result<(), AppError> {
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
        self.refresh_login_origins();
        Ok(true)
    }

    /// Reloads the set of origins with a saved login from storage.
    pub(super) fn refresh_login_origins(&mut self) {
        self.login_origins = login_origins_of(&self.storage);
    }

    /// Whether the key button shows for a tab: its page reported a login form
    /// at this very origin and the origin has saved logins. Never in a
    /// protected window.
    pub(super) fn logins_available(&self, protected: bool, view: ViewId, url: &Url) -> bool {
        if protected {
            return false;
        }
        let (Some(seen), Some(origin)) = (self.login_forms.get(&view), origin_of(url.as_str()))
        else {
            return false;
        };
        *seen == origin && self.login_origins.contains(&origin)
    }

    /// Forgets what the page of `view` told about logins (tab or window closed).
    pub(super) fn forget_login_state(&mut self, view: ViewId) {
        self.login_forms.remove(&view);
        self.login_offers.remove(&view);
    }

    /// Drops the login form mark and the offer of `view` when its tab is gone
    /// or is no longer on the origin they belong to.
    pub(super) fn sync_login_state(&mut self, view: ViewId) {
        let current = self
            .windows
            .tab_of_view(view)
            .and_then(|t| origin_of(t.url.as_str()));
        if self.login_forms.get(&view) != current.as_ref() {
            self.login_forms.remove(&view);
        }
        if self
            .login_offers
            .get(&view)
            .is_some_and(|p| Some(&p.origin) != current.as_ref())
        {
            self.login_offers.remove(&view);
        }
    }

    /// `LoginFormSeen`: the page of `view` has a login form.
    pub(super) fn on_login_form_seen(&mut self, view: ViewId) {
        if self.windows.is_protected_view(view) {
            return;
        }
        if let Some(origin) = self
            .windows
            .tab_of_view(view)
            .and_then(|t| origin_of(t.url.as_str()))
        {
            self.login_forms.insert(view, origin);
        }
    }

    /// `LoginSubmitted`: offers to save the login unless the window is private
    /// or protected, the address is not a fillable origin, or the very same
    /// login is already saved (then it only counts as used). The password is
    /// kept in memory only and never logged.
    pub(super) fn on_login_submitted(
        &mut self,
        view: ViewId,
        url: &Url,
        username: &str,
        password: &Secret,
    ) {
        if self.windows.tab_of_view(view).is_none()
            || self.windows.is_private_view(view)
            || self.windows.is_protected_view(view)
            || password.is_empty()
        {
            return;
        }
        let Some(origin) = origin_of(url.as_str()) else {
            return;
        };
        let rows = match self.storage.logins_for_origin(&origin) {
            Ok(rows) => rows,
            Err(err) => {
                eprintln!("oxira: reading saved logins failed: {err}");
                return;
            }
        };
        let mut update = false;
        if let Some(row) = rows.into_iter().find(|r| r.username == username) {
            let key = match self.password_key() {
                Ok(key) => key,
                Err(err) => {
                    eprintln!("oxira: saved logins cannot be compared: {err}");
                    return;
                }
            };
            // A row that does not decrypt is replaced by the new login.
            if let Ok(mut plain) = open(&key, &row.password) {
                let same = plain == password.expose().as_bytes();
                plain.zeroize();
                if same {
                    let now = (self.config.clock)();
                    if let Err(err) = self.storage.touch_login(row.id, now) {
                        eprintln!("oxira: marking a login as used failed: {err}");
                    }
                    self.login_offers.remove(&view);
                    return;
                }
            }
            update = true;
        }
        self.login_offers.insert(
            view,
            PendingLogin {
                origin,
                username: username.to_owned(),
                password: password.clone(),
                update,
            },
        );
    }

    /// "Save" on the offer of tab `id`: stores it and clears the offer.
    pub(super) fn save_login_offer(&mut self, id: TabId) -> Result<bool, AppError> {
        let view = id.view();
        self.require_view(view)?;
        let Some(pending) = self.login_offers.remove(&view) else {
            return Ok(false);
        };
        self.save_login(
            view,
            &pending.origin,
            &pending.username,
            pending.password.expose(),
        )
    }

    /// The user picked saved login `login_id` for tab `id`: sends the fill to
    /// the engine. Refused (`Ok(false)`) in a protected window, for an address
    /// that is not a fillable origin and for a login of another origin.
    pub(super) fn fill_login(&mut self, id: TabId, login_id: i64) -> Result<bool, AppError> {
        let view = id.view();
        self.require_view(view)?;
        if self.windows.is_protected_view(view) {
            return Ok(false);
        }
        let Some(url) = self.windows.tab_of_view(view).map(|t| t.url.clone()) else {
            return Ok(false);
        };
        let Some(origin) = origin_of(url.as_str()) else {
            return Ok(false);
        };
        let Some(password) = self.login_password(view, login_id, url.as_str())? else {
            return Ok(false);
        };
        let Some(row) = self.storage.login_by_id(login_id)? else {
            return Ok(false);
        };
        self.exec(vec![EngineCommand::FillLogin {
            view,
            origin,
            username: row.username,
            password: Secret::new(password),
        }])?;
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
