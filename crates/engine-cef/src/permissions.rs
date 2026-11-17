//! Site permission requests of normal and private views (camera, microphone,
//! location, notifications).
//!
//! CEF (Alloy style, see `command_handler`) tells us about a request through
//! one of two callbacks of the permission handler (`protection`):
//!
//! - `on_request_media_access_permission`: `getUserMedia` (camera, microphone)
//!   and screen capture. Alloy's default answer is "deny".
//! - `on_show_permission_prompt`: geolocation, notifications, and the other
//!   permission types (CEF's constants `CEF_PERMISSION_TYPE_*`). Alloy's
//!   default is "ignore". It also covers camera and microphone streams, in
//!   case a request arrives there.
//!
//! Both are handled the same way: the request is mapped to
//! [`PermissionKind`]s by pure functions below; a request with any other kind
//! (screen or system audio capture, clipboard, MIDI, ...) or from an origin
//! that is not a web origin is denied at once; screen sharing is not supported
//! yet. Anything else is kept here with its CEF callback, reported to the app
//! as `PermissionRequested`, and answered by `ResolvePermission`. A request
//! also ends, denied, when its view closes, its main frame starts a new load,
//! or after [`TIMEOUT`] without an answer, so a page never hangs. Protected
//! views never ask (see `protection`).
//!
//! The origin comes from CEF's requesting origin (the origin of the frame that
//! asks, so an iframe's own origin), never from page text.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use cef::{
    ImplMediaAccessCallback, ImplPermissionPromptCallback, MediaAccessCallback,
    PermissionPromptCallback, PermissionRequestResult,
};
use engine_api::{EngineEvent, PermissionKind, ViewId};

use crate::{Inner, lock};

/// How long a request may wait for the user.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(60);

/// `CEF_MEDIA_PERMISSION_DEVICE_AUDIO_CAPTURE`.
const MEDIA_AUDIO: u32 = 1;
/// `CEF_MEDIA_PERMISSION_DEVICE_VIDEO_CAPTURE`.
const MEDIA_VIDEO: u32 = 2;
/// `CEF_PERMISSION_TYPE_CAMERA_STREAM`.
const PROMPT_CAMERA: u32 = 4;
/// `CEF_PERMISSION_TYPE_GEOLOCATION`.
const PROMPT_LOCATION: u32 = 256;
/// `CEF_PERMISSION_TYPE_MIC_STREAM`.
const PROMPT_MICROPHONE: u32 = 4096;
/// `CEF_PERMISSION_TYPE_NOTIFICATIONS`.
const PROMPT_NOTIFICATIONS: u32 = 32768;

/// The kinds of a media access request, or `None` when it must be denied:
/// no bits, or any bit but audio and video device capture (desktop capture).
pub(crate) fn media_kinds(bits: u32) -> Option<Vec<PermissionKind>> {
    if bits == 0 || bits & !(MEDIA_AUDIO | MEDIA_VIDEO) != 0 {
        return None;
    }
    let mut kinds = Vec::new();
    if bits & MEDIA_VIDEO != 0 {
        kinds.push(PermissionKind::Camera);
    }
    if bits & MEDIA_AUDIO != 0 {
        kinds.push(PermissionKind::Microphone);
    }
    Some(kinds)
}

/// The kinds of a permission prompt, or `None` when it must be denied: no
/// bits, or any type that is not camera, microphone, location or notifications.
pub(crate) fn prompt_kinds(bits: u32) -> Option<Vec<PermissionKind>> {
    let known = PROMPT_CAMERA | PROMPT_LOCATION | PROMPT_MICROPHONE | PROMPT_NOTIFICATIONS;
    if bits == 0 || bits & !known != 0 {
        return None;
    }
    let mut kinds = Vec::new();
    for (bit, kind) in [
        (PROMPT_CAMERA, PermissionKind::Camera),
        (PROMPT_MICROPHONE, PermissionKind::Microphone),
        (PROMPT_LOCATION, PermissionKind::Location),
        (PROMPT_NOTIFICATIONS, PermissionKind::Notifications),
    ] {
        if bits & bit != 0 {
            kinds.push(kind);
        }
    }
    Some(kinds)
}

/// The bits to pass to `MediaAccessCallback::cont` when the user allows: for
/// `getUserMedia` CEF requires exactly the requested bits.
pub(crate) fn media_grant(requested: u32) -> u32 {
    requested
}

/// What to do with a request.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    /// Deny at once.
    Deny,
    /// Ask the app.
    Ask {
        origin: String,
        kinds: Vec<PermissionKind>,
    },
}

/// Decides a request: a protected view, an unmappable request or an origin
/// that is not a web origin (`https`, or `http` on localhost) is denied.
pub(crate) fn decide(
    protected: bool,
    requesting_origin: &str,
    kinds: Option<Vec<PermissionKind>>,
) -> Decision {
    if protected {
        return Decision::Deny;
    }
    match (core_passwords::origin_of(requesting_origin), kinds) {
        (Some(origin), Some(kinds)) if !kinds.is_empty() => Decision::Ask { origin, kinds },
        _ => Decision::Deny,
    }
}

/// A request waiting for the app.
struct Entry<T> {
    view: ViewId,
    answer: T,
    prompt_id: Option<u64>,
    since: Instant,
}

/// Waiting requests by request id. `T` is what answers one (CEF's callback).
pub(crate) struct Requests<T> {
    next: u64,
    waiting: HashMap<u64, Entry<T>>,
}

impl<T> Default for Requests<T> {
    fn default() -> Self {
        Self {
            next: 1,
            waiting: HashMap::new(),
        }
    }
}

impl<T> Requests<T> {
    /// Keeps a request; returns its fresh id.
    pub(crate) fn add(
        &mut self,
        view: ViewId,
        answer: T,
        prompt_id: Option<u64>,
        now: Instant,
    ) -> u64 {
        let id = self.next;
        self.next += 1;
        self.waiting.insert(
            id,
            Entry {
                view,
                answer,
                prompt_id,
                since: now,
            },
        );
        id
    }

    /// Removes one request (`None` for an unknown or answered id).
    pub(crate) fn take(&mut self, id: u64) -> Option<T> {
        self.waiting.remove(&id).map(|e| e.answer)
    }

    /// Removes every request of `view`.
    pub(crate) fn take_view(&mut self, view: ViewId) -> Vec<T> {
        self.take_where(|e| e.view == view)
    }

    /// Removes the requests waiting for [`TIMEOUT`] or longer.
    pub(crate) fn take_expired(&mut self, now: Instant) -> Vec<T> {
        self.take_where(|e| now.saturating_duration_since(e.since) >= TIMEOUT)
    }

    /// Forgets the request of CEF prompt `prompt_id` (CEF dismissed it itself).
    pub(crate) fn forget_prompt(&mut self, prompt_id: u64) {
        self.waiting.retain(|_, e| e.prompt_id != Some(prompt_id));
    }

    fn take_where(&mut self, f: impl Fn(&Entry<T>) -> bool) -> Vec<T> {
        let ids: Vec<u64> = self
            .waiting
            .iter()
            .filter(|(_, e)| f(e))
            .map(|(id, _)| *id)
            .collect();
        ids.into_iter()
            .filter_map(|id| self.waiting.remove(&id).map(|e| e.answer))
            .collect()
    }
}

/// How a waiting request is answered in CEF.
pub(crate) enum Answer {
    Media {
        callback: MediaAccessCallback,
        bits: u32,
    },
    Prompt {
        callback: PermissionPromptCallback,
    },
}

impl Answer {
    /// Allows exactly what was requested, or denies.
    pub(crate) fn finish(self, allow: bool) {
        match (self, allow) {
            (Self::Media { callback, bits }, true) => callback.cont(media_grant(bits)),
            (Self::Media { callback, .. }, false) => callback.cancel(),
            (Self::Prompt { callback }, true) => callback.cont(PermissionRequestResult::ACCEPT),
            (Self::Prompt { callback }, false) => callback.cont(PermissionRequestResult::DENY),
        }
    }
}

impl Inner {
    /// Keeps `answer` and reports the request to the app. Logs only kind names
    /// and the origin.
    pub(crate) fn ask_permission(
        &self,
        view: ViewId,
        origin: String,
        kinds: Vec<PermissionKind>,
        answer: Answer,
        prompt_id: Option<u64>,
    ) {
        let request_id = lock(&self.permissions).add(view, answer, prompt_id, Instant::now());
        tracing::debug!(
            origin = %origin,
            kinds = ?kinds.iter().map(|k| k.name()).collect::<Vec<_>>(),
            "permission requested"
        );
        self.emit(EngineEvent::PermissionRequested {
            view,
            request_id,
            origin,
            kinds,
        });
    }

    /// `ResolvePermission`: an unknown id is ignored.
    pub(crate) fn resolve_permission(&self, request_id: u64, allow: bool) {
        let answer = lock(&self.permissions).take(request_id);
        if let Some(answer) = answer {
            answer.finish(allow);
        }
    }

    /// Denies every waiting request of `view` (view closed, new load).
    pub(crate) fn deny_view_permissions(&self, view: ViewId) {
        let answers = lock(&self.permissions).take_view(view);
        for answer in answers {
            answer.finish(false);
        }
    }

    /// Denies the requests that waited too long. Called from the pump.
    pub(crate) fn expire_permissions(&self) {
        let answers = lock(&self.permissions).take_expired(Instant::now());
        for answer in answers {
            answer.finish(false);
        }
    }

    /// CEF dismissed prompt `prompt_id` itself: nothing left to answer.
    pub(crate) fn dismiss_permission_prompt(&self, prompt_id: u64) {
        lock(&self.permissions).forget_prompt(prompt_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PermissionKind::{Camera, Location, Microphone, Notifications};

    #[test]
    fn media_bits_map_to_kinds() {
        assert_eq!(media_kinds(1), Some(vec![Microphone]));
        assert_eq!(media_kinds(2), Some(vec![Camera]));
        assert_eq!(media_kinds(3), Some(vec![Camera, Microphone]));
    }

    #[test]
    fn desktop_capture_or_no_bits_is_denied() {
        for bits in [0, 4, 8, 12, 1 | 4, 2 | 8, 3 | 4 | 8, 16] {
            assert_eq!(media_kinds(bits), None, "bits {bits}");
        }
    }

    #[test]
    fn the_granted_bits_are_exactly_the_requested_ones() {
        for bits in [1, 2, 3] {
            assert_eq!(media_grant(bits), bits);
        }
    }

    #[test]
    fn prompt_types_map_to_kinds() {
        assert_eq!(prompt_kinds(4), Some(vec![Camera]));
        assert_eq!(prompt_kinds(4096), Some(vec![Microphone]));
        assert_eq!(prompt_kinds(256), Some(vec![Location]));
        assert_eq!(prompt_kinds(32768), Some(vec![Notifications]));
        assert_eq!(
            prompt_kinds(4 | 4096 | 256 | 32768),
            Some(vec![Camera, Microphone, Location, Notifications])
        );
    }

    #[test]
    fn unknown_prompt_types_are_denied() {
        // Clipboard, MIDI, storage access, sensors, and a known one mixed with one.
        for bits in [0, 16, 8192, 1_048_576, 268_435_456, 256 | 16, 4 | 8192] {
            assert_eq!(prompt_kinds(bits), None, "bits {bits}");
        }
    }

    #[test]
    fn a_protected_view_always_denies() {
        assert_eq!(
            decide(true, "https://a.example/", Some(vec![Camera])),
            Decision::Deny
        );
    }

    #[test]
    fn only_web_origins_are_asked() {
        let ask = decide(false, "https://a.example/", Some(vec![Camera]));
        assert_eq!(
            ask,
            Decision::Ask {
                origin: "https://a.example".into(),
                kinds: vec![Camera]
            }
        );
        assert!(matches!(
            decide(false, "http://localhost:3000", Some(vec![Location])),
            Decision::Ask { origin, .. } if origin == "http://localhost:3000"
        ));
        for origin in [
            "http://a.example/",
            "file:///x",
            "data:text/html,a",
            "",
            "null",
        ] {
            assert_eq!(decide(false, origin, Some(vec![Camera])), Decision::Deny);
        }
    }

    #[test]
    fn an_unmappable_request_is_denied() {
        assert_eq!(decide(false, "https://a.example/", None), Decision::Deny);
        assert_eq!(
            decide(false, "https://a.example/", Some(Vec::new())),
            Decision::Deny
        );
    }

    #[test]
    fn requests_are_answered_once_by_id() {
        let mut r = Requests::default();
        let t = Instant::now();
        let a = r.add(ViewId(1), "a", None, t);
        let b = r.add(ViewId(1), "b", Some(7), t);
        assert_ne!(a, b);
        assert_eq!(r.take(a), Some("a"));
        assert_eq!(r.take(a), None, "answered once");
        assert_eq!(r.take(999), None, "unknown id");
        r.forget_prompt(7);
        assert_eq!(r.take(b), None, "dismissed by CEF");
    }

    #[test]
    fn a_closing_view_takes_only_its_own_requests() {
        let mut r = Requests::default();
        let t = Instant::now();
        r.add(ViewId(1), "a", None, t);
        r.add(ViewId(2), "b", None, t);
        r.add(ViewId(1), "c", None, t);
        let mut got = r.take_view(ViewId(1));
        got.sort_unstable();
        assert_eq!(got, ["a", "c"]);
        assert_eq!(r.take_view(ViewId(2)), ["b"]);
    }

    #[test]
    fn requests_expire_after_the_timeout() {
        let mut r = Requests::default();
        let t = Instant::now();
        r.add(ViewId(1), "old", None, t);
        r.add(ViewId(1), "new", None, t + Duration::from_secs(30));
        assert!(r.take_expired(t + Duration::from_secs(59)).is_empty());
        assert_eq!(r.take_expired(t + TIMEOUT), ["old"]);
        assert_eq!(r.take_expired(t + Duration::from_secs(90)), ["new"]);
    }
}
