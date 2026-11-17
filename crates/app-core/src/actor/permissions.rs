//! Site permissions (camera, microphone, location, notifications) inside the
//! actor.
//!
//! The engine reports a request (`PermissionRequested`) and holds it until the
//! core answers with `ResolvePermission`. The core answers by itself when every
//! asked kind has a remembered decision (any "block" wins), else it publishes
//! the first waiting request of the tab as [`TabInfo::permission_prompt`] (later
//! ones wait their turn) and answers when the user does.
//!
//! Remembered decisions of a normal window are stored in the profile. A private
//! window keeps its own in memory only, for that window, and never reads the
//! profile's list (like Chrome's incognito not inheriting "allow"). A protected
//! window never asks: everything is denied. Only the origin, the kinds and the
//! tab are ever handled here; nothing of the page.
//!
//! A waiting request is denied when its tab or window closes, when the tab's
//! page starts a new load, or when it goes to another origin.

use std::collections::{HashMap, VecDeque};

use core_passwords::origin_of;
use core_tabs::{TabId, WindowId};
use engine_api::{EngineCommand, PermissionKind, ViewId};

use super::Actor;
use crate::{AppError, PermissionPrompt, SitePermission};

/// A request waiting for the user, with the origin of the page it came from.
pub(super) struct Waiting {
    prompt: PermissionPrompt,
    /// Origin of the tab's main page when the request came (`None`: not a
    /// web origin).
    page_origin: Option<String>,
}

/// Decisions of one private window: lost when it closes.
pub(super) type PrivateDecisions = HashMap<(String, PermissionKind), bool>;

/// What the stored decisions say about a request.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Allow,
    Deny,
    Ask,
}

/// Allow when every kind is allowed, deny when any is blocked, else ask.
pub(super) fn verdict(decisions: &[Option<bool>]) -> Verdict {
    if decisions.contains(&Some(false)) {
        Verdict::Deny
    } else if !decisions.is_empty() && decisions.iter().all(|d| *d == Some(true)) {
        Verdict::Allow
    } else {
        Verdict::Ask
    }
}

impl Actor {
    /// The remembered decision for `origin` and `kind` in the window.
    fn remembered(
        &self,
        window: WindowId,
        private: bool,
        origin: &str,
        kind: PermissionKind,
    ) -> Option<bool> {
        if private {
            return self
                .perm_private
                .get(&window)
                .and_then(|m| m.get(&(origin.to_owned(), kind)))
                .copied();
        }
        match self.storage.site_permission(origin, kind.name()) {
            Ok(decision) => decision,
            Err(err) => {
                eprintln!("oxira: reading site permissions failed: {err}");
                None
            }
        }
    }

    fn resolve_permission(&self, request_id: u64, allow: bool) {
        if let Err(err) = self.exec(vec![EngineCommand::ResolvePermission { request_id, allow }]) {
            eprintln!("oxira: answering a permission request failed: {err}");
        }
    }

    /// `PermissionRequested`.
    pub(super) fn on_permission_requested(
        &mut self,
        view: ViewId,
        request_id: u64,
        origin: &str,
        kinds: &[PermissionKind],
    ) {
        let Some(window) = self
            .windows
            .window_of(TabId(view.0))
            .map(|w| (w.id, w.private, w.protected))
        else {
            self.resolve_permission(request_id, false);
            return;
        };
        let (window, private, protected) = window;
        if protected || kinds.is_empty() {
            self.resolve_permission(request_id, false);
            return;
        }
        let decisions: Vec<Option<bool>> = kinds
            .iter()
            .map(|k| self.remembered(window, private, origin, *k))
            .collect();
        match verdict(&decisions) {
            Verdict::Allow => self.resolve_permission(request_id, true),
            Verdict::Deny => self.resolve_permission(request_id, false),
            Verdict::Ask => {
                let page_origin = self
                    .windows
                    .tab_of_view(view)
                    .and_then(|t| origin_of(t.url.as_str()));
                self.perm_waiting
                    .entry(view)
                    .or_default()
                    .push_back(Waiting {
                        prompt: PermissionPrompt {
                            request_id,
                            origin: origin.to_owned(),
                            kinds: kinds.to_vec(),
                        },
                        page_origin,
                    });
            }
        }
    }

    /// The prompt showing on `view` (the first waiting request).
    pub(super) fn permission_prompt_of(&self, view: ViewId) -> Option<PermissionPrompt> {
        self.perm_waiting
            .get(&view)
            .and_then(VecDeque::front)
            .map(|w| w.prompt.clone())
    }

    /// The user's answer for the prompt on tab `id`. With `remember` the
    /// decision is kept for every asked kind (profile, or this private window's
    /// memory). A tab without a prompt is ignored.
    pub(super) fn answer_permission(
        &mut self,
        id: TabId,
        allow: bool,
        remember: bool,
    ) -> Result<(), AppError> {
        let view = id.view();
        let Some(window) = self
            .windows
            .window_of(id)
            .map(|w| (w.id, w.private, w.protected))
        else {
            return Err(AppError::Tab(core_tabs::TabError::UnknownTab(id)));
        };
        let Some(waiting) = self
            .perm_waiting
            .get_mut(&view)
            .and_then(VecDeque::pop_front)
        else {
            return Ok(());
        };
        let (window, private, protected) = window;
        // A protected window never asks, so never gets here; never allow there.
        let allow = allow && !protected;
        self.resolve_permission(waiting.prompt.request_id, allow);
        let mut stored = Ok(());
        if remember && !protected {
            let now = (self.config.clock)();
            for kind in &waiting.prompt.kinds {
                if private {
                    self.perm_private
                        .entry(window)
                        .or_default()
                        .insert((waiting.prompt.origin.clone(), *kind), allow);
                } else if let Err(err) = self.storage.set_site_permission(
                    &waiting.prompt.origin,
                    kind.name(),
                    allow,
                    now,
                ) {
                    stored = Err(AppError::from(err));
                }
            }
        }
        self.settle_waiting(view);
        stored
    }

    /// After an answer: waiting requests that the new decisions already settle
    /// are answered without a prompt.
    fn settle_waiting(&mut self, view: ViewId) {
        let Some((window, private)) = self
            .windows
            .window_of(TabId(view.0))
            .map(|w| (w.id, w.private))
        else {
            return;
        };
        while let Some(front) = self.perm_waiting.get(&view).and_then(VecDeque::front) {
            let decisions: Vec<Option<bool>> = front
                .prompt
                .kinds
                .iter()
                .map(|k| self.remembered(window, private, &front.prompt.origin, *k))
                .collect();
            let request_id = front.prompt.request_id;
            match verdict(&decisions) {
                Verdict::Ask => break,
                v => {
                    self.resolve_permission(request_id, v == Verdict::Allow);
                    if let Some(queue) = self.perm_waiting.get_mut(&view) {
                        queue.pop_front();
                    }
                }
            }
        }
        if self.perm_waiting.get(&view).is_some_and(VecDeque::is_empty) {
            self.perm_waiting.remove(&view);
        }
    }

    /// Denies and forgets every waiting request of `view` (tab or window
    /// closing, new load, other origin).
    pub(super) fn deny_waiting(&mut self, view: ViewId) {
        if let Some(queue) = self.perm_waiting.remove(&view) {
            for waiting in queue {
                self.resolve_permission(waiting.prompt.request_id, false);
            }
        }
    }

    /// Forgets the waiting requests of `view` without answering (the engine
    /// already ended them, as its view is gone).
    pub(super) fn forget_waiting(&mut self, view: ViewId) {
        self.perm_waiting.remove(&view);
    }

    /// Denies the waiting requests of `view` that belong to another origin than
    /// the tab's page now has.
    pub(super) fn sync_permission_state(&mut self, view: ViewId) {
        let current = self
            .windows
            .tab_of_view(view)
            .and_then(|t| origin_of(t.url.as_str()));
        let moved = self
            .perm_waiting
            .get(&view)
            .is_some_and(|q| q.iter().any(|w| w.page_origin != current));
        if moved {
            self.deny_waiting(view);
        }
    }

    /// Every remembered decision of the profile, by origin.
    pub(super) fn site_permissions(&self) -> Result<Vec<SitePermission>, AppError> {
        Ok(self
            .storage
            .all_site_permissions()?
            .into_iter()
            .filter_map(|r| {
                Some(SitePermission {
                    kind: PermissionKind::from_name(&r.kind)?,
                    origin: r.origin,
                    allow: r.allow,
                })
            })
            .collect())
    }
}
