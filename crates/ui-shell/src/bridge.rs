//! Bridge between the view-model and app-core. No Slint types, no window.
//!
//! [`Bridge::spawn`] runs one task (on the caller's tokio runtime) that
//! * turns view-model [`Command`]s into [`BrowserHandle`] calls, and
//! * turns app-core tab state into view-model [`Update`]s.
//!
//! The task sleeps until a command arrives or app-core reports a tab change
//! through [`BrowserHandle::watch_tabs`]; nothing is polled. Tab state is
//! reconciled (diffed against what the view-model was last told), so the
//! updates are the same whether a change came from a command or from an
//! engine event, and repeating the reconcile is harmless.
//!
//! Windows: every app-core window has its own [`Mirror`]. The sink hears
//! [`Event::WindowOpened`] when a window appears (also the windows that exist
//! at start), [`Event::Updates`] for the view-model of one window, and
//! [`Event::WindowClosed`] when app-core closed one. Commands name the window
//! they come from ([`CommandSender::send_to`]); [`CommandSender::send`] leaves
//! it to app-core (the first normal window).
//!
//! Ids: the view-model's [`TabId`] is the number inside app-core's
//! [`CoreTabId`] ([`from_core`] / [`to_core`]). Ids are never reused within a
//! run; after a restart the restored tabs get fresh ones.

use std::collections::BTreeMap;

use app_core::{AppError, BrowserHandle, Lifecycle, TabId as CoreTabId, TabInfo, WindowId};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::view_model::{Command, LoginOfferView, PermissionPromptView, TabId, TabView, Update};

/// View-model id of an app-core tab.
#[must_use]
pub fn from_core(id: CoreTabId) -> TabId {
    id.0
}

/// App-core id of a view-model tab.
#[must_use]
pub fn to_core(id: TabId) -> CoreTabId {
    CoreTabId(id)
}

/// `about:blank` is shown as an empty address.
fn display_url(info: &TabInfo) -> String {
    if info.url.as_str() == "about:blank" {
        String::new()
    } else {
        info.url.to_string()
    }
}

fn tab_view(info: &TabInfo) -> TabView {
    let url = display_url(info);
    // A blank page is always "New tab"; the mock engine titles it "Mock: ".
    let title = if url.is_empty() {
        "New tab".to_owned()
    } else if !info.title.trim().is_empty() {
        info.title.clone()
    } else {
        url.clone()
    };
    TabView {
        id: from_core(info.id),
        title,
        url,
        loading: info.loading,
        progress: info.progress,
        can_go_back: info.can_go_back,
        can_go_forward: info.can_go_forward,
        favicon: info.favicon.clone(),
        zoom: info.zoom,
        find: info.find.map(|f| (f.count, f.active)),
        pinned: info.pinned,
        muted: info.muted,
        fullscreen: info.fullscreen,
        bookmarked: info.bookmarked,
        protected: info.protected,
        logins_available: info.logins_available,
        login_offer: info.login_offer.as_ref().map(|o| LoginOfferView {
            origin: o.origin.clone(),
            username: o.username.clone(),
            update: o.update,
        }),
        permission_prompt: info
            .permission_prompt
            .as_ref()
            .map(|p| PermissionPromptView {
                request_id: p.request_id,
                origin: p.origin.clone(),
                kinds: p.kinds.clone(),
            }),
    }
}

/// Remembers what the view-model was last told and computes the next updates.
#[derive(Debug, Default)]
pub struct Mirror {
    tabs: Vec<TabView>,
    active: Option<TabId>,
}

impl Mirror {
    /// Updates that bring the view-model from the last state to `infos`.
    /// Order: opened, changed, activated, closed (so a closed active tab never
    /// leaves the view-model guessing a neighbour).
    pub fn diff(&mut self, infos: &[TabInfo]) -> Vec<Update> {
        let new: Vec<TabView> = infos.iter().map(tab_view).collect();
        let new_active = infos
            .iter()
            .find(|t| t.lifecycle == Lifecycle::Active)
            .map(|t| from_core(t.id));
        let mut out = Vec::new();
        for tab in &new {
            match self.tabs.iter().find(|t| t.id == tab.id) {
                None => out.push(Update::TabOpened {
                    tab: tab.clone(),
                    activate: false,
                }),
                Some(old) if old != tab => out.push(Update::TabChanged(tab.clone())),
                Some(_) => {}
            }
        }
        if new_active != self.active
            && let Some(id) = new_active
        {
            out.push(Update::TabActivated(id));
        }
        for old in &self.tabs {
            if !new.iter().any(|t| t.id == old.id) {
                out.push(Update::TabClosed(old.id));
            }
        }
        // Tabs both lists know keep their order unless the core moved one
        // (a drag, a pin, a reopened tab).
        let kept_old = self
            .tabs
            .iter()
            .map(|t| t.id)
            .filter(|id| new.iter().any(|t| t.id == *id));
        let kept_new = new
            .iter()
            .map(|t| t.id)
            .filter(|id| self.tabs.iter().any(|t| t.id == *id));
        if kept_old.ne(kept_new) {
            out.push(Update::TabsReordered(new.iter().map(|t| t.id).collect()));
        }
        self.tabs = new;
        self.active = new_active;
        out
    }
}

/// What the bridge tells the UI.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A window exists (restored, or opened by a command); the UI shows one.
    /// Sent once per window, before its first updates.
    WindowOpened {
        /// The window.
        window: WindowId,
        /// Whether it is private.
        private: bool,
    },
    /// Updates for the view-model of `window`.
    Updates {
        /// The window.
        window: WindowId,
        /// What changed, in order.
        updates: Vec<Update>,
    },
    /// App-core closed the window.
    WindowClosed(WindowId),
}

/// Sends commands to a running bridge; cheap to clone, usable from any thread.
#[derive(Clone)]
pub struct CommandSender {
    tx: mpsc::UnboundedSender<Input>,
}

enum Input {
    Command(Option<WindowId>, Command),
    Quit,
}

impl CommandSender {
    /// Queue a command that is not tied to a window (app-core uses the first
    /// normal window for commands that need one). Ignored once the bridge has
    /// stopped.
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Input::Command(None, command));
    }

    /// Queue a command from `window`: a new tab or a reopened tab goes there.
    pub fn send_to(&self, window: WindowId, command: Command) {
        let _ = self.tx.send(Input::Command(Some(window), command));
    }

    /// Ask the bridge to finish the queued commands, save the session and stop.
    pub fn quit(&self) {
        let _ = self.tx.send(Input::Quit);
    }
}

/// The running bridge task.
pub struct Bridge {
    sender: CommandSender,
    task: JoinHandle<Result<(), AppError>>,
}

impl Bridge {
    /// Start the bridge on the current tokio runtime. `sink` gets every event
    /// (called on the bridge task; hop to the UI thread inside it). The
    /// current windows and their tabs are delivered first.
    pub fn spawn(handle: BrowserHandle, sink: impl FnMut(Event) + Send + 'static) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(run(handle, rx, sink));
        Self {
            sender: CommandSender { tx },
            task,
        }
    }

    /// A sender for UI callbacks.
    #[must_use]
    pub fn sender(&self) -> CommandSender {
        self.sender.clone()
    }

    /// Finish queued commands, save the session through app-core and stop.
    ///
    /// # Errors
    /// The final save failing, or the task having panicked (as `Closed`).
    pub async fn shutdown(self) -> Result<(), AppError> {
        self.sender.quit();
        self.wait().await
    }

    /// Keep running until some sender asks to quit, then return once the
    /// session is saved. Use this when the UI owns the quit.
    ///
    /// # Errors
    /// Same as [`Bridge::shutdown`].
    pub async fn wait(self) -> Result<(), AppError> {
        self.task.await.unwrap_or(Err(AppError::Closed))
    }
}

/// What the view-models were last told, window by window.
#[derive(Default)]
struct Mirrors {
    windows: BTreeMap<WindowId, Mirror>,
}

impl Mirrors {
    /// Events that bring the UI from the last state to the app-core state:
    /// new windows, per-window updates, closed windows.
    fn diff(&mut self, windows: &[app_core::WindowInfo], infos: &[TabInfo]) -> Vec<Event> {
        let mut out = Vec::new();
        for w in windows {
            let fresh = !self.windows.contains_key(&w.id);
            if fresh {
                out.push(Event::WindowOpened {
                    window: w.id,
                    private: w.private,
                });
            }
            let own: Vec<TabInfo> = infos.iter().filter(|t| t.window == w.id).cloned().collect();
            let mirror = self.windows.entry(w.id).or_default();
            let updates = mirror.diff(&own);
            if !updates.is_empty() {
                out.push(Event::Updates {
                    window: w.id,
                    updates,
                });
            }
        }
        let gone: Vec<WindowId> = self
            .windows
            .keys()
            .copied()
            .filter(|id| !windows.iter().any(|w| w.id == *id))
            .collect();
        for id in gone {
            self.windows.remove(&id);
            out.push(Event::WindowClosed(id));
        }
        out
    }
}

async fn run(
    handle: BrowserHandle,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut sink: impl FnMut(Event) + Send,
) -> Result<(), AppError> {
    let mut mirrors = Mirrors::default();
    let mut changes = handle.watch_tabs();
    // Reads the windows too: a window can be empty for a moment (its last tab
    // closes before the blank one opens) and must not look closed.
    async fn push(
        handle: &BrowserHandle,
        infos: &[TabInfo],
        mirrors: &mut Mirrors,
        sink: &mut (impl FnMut(Event) + Send),
    ) {
        let Ok(windows) = handle.windows().await else {
            return;
        };
        for event in mirrors.diff(&windows, infos) {
            sink(event);
        }
    }
    let first = changes.borrow_and_update().clone();
    push(&handle, &first, &mut mirrors, &mut sink).await;
    loop {
        tokio::select! {
            item = input.recv() => match item {
                Some(Input::Command(window, command)) => {
                    if let Err(err) = execute(&handle, window, command).await {
                        eprintln!("tower: {err}");
                    }
                    // Requests are answered in order, so this reflects the command.
                    if let Ok(tabs) = handle.tabs().await {
                        push(&handle, &tabs, &mut mirrors, &mut sink).await;
                    }
                }
                Some(Input::Quit) | None => break,
            },
            changed = changes.changed() => {
                if changed.is_err() {
                    break;
                }
                let tabs = changes.borrow_and_update().clone();
                push(&handle, &tabs, &mut mirrors, &mut sink).await;
            }
        }
    }
    handle.shutdown().await
}

/// Run one command against app-core. `window` is the window it came from.
async fn execute(
    handle: &BrowserHandle,
    window: Option<WindowId>,
    command: Command,
) -> Result<(), AppError> {
    match command {
        Command::NewTab => match window {
            Some(window) => handle.open_tab_in(window, "", true).await.map(|_| ()),
            None => handle.open_tab("", true).await.map(|_| ()),
        },
        // After the active tab (the strip puts a new tab there); `clean` and the search
        // engine rules of `open_tab` are the same ones `navigate` uses.
        Command::OpenInNewTab(input) => match window {
            Some(window) => handle.open_tab_in(window, &input, true).await.map(|_| ()),
            None => handle.open_tab(&input, true).await.map(|_| ()),
        },
        Command::NewWindow { private } => handle.new_window(private).await.map(|_| ()),
        Command::CloseWindow => match window {
            Some(window) => handle.close_window(window).await,
            None => Ok(()),
        },
        // Handled by the application before the bridge (the settings panel, the quit).
        Command::ShowSettings(_) | Command::ToggleSettings | Command::Quit => Ok(()),
        Command::CloseTab(id) => handle.close_tab(to_core(id)).await,
        Command::ActivateTab(id) => handle.activate(to_core(id)).await,
        Command::Navigate { tab, input } => handle.navigate(to_core(tab), &input).await,
        Command::Back(id) => handle.go_back(to_core(id)).await,
        Command::Forward(id) => handle.go_forward(to_core(id)).await,
        Command::Reload(id) => handle.reload(to_core(id)).await,
        Command::Stop(id) => handle.stop(to_core(id)).await,
        Command::Find {
            tab,
            text,
            forward,
            find_next,
        } => handle.find(to_core(tab), &text, forward, find_next).await,
        Command::StopFinding(id) => handle.stop_finding(to_core(id)).await,
        Command::Print(id) => handle.print(to_core(id)).await,
        Command::ToggleDevTools(id) => handle.toggle_dev_tools(to_core(id)).await,
        Command::ToggleBookmark(id) => handle.toggle_bookmark(to_core(id)).await.map(|_| ()),
        Command::SaveLoginOffer(id) => handle.save_login_offer(to_core(id)).await.map(|_| ()),
        Command::DismissLoginOffer(id) => handle.dismiss_login_offer(to_core(id)).await,
        Command::AnswerPermission {
            tab,
            allow,
            remember,
        } => {
            handle
                .answer_permission(to_core(tab), allow, remember)
                .await
        }
        Command::FillLogin { tab, login_id } => {
            handle.fill_login(to_core(tab), login_id).await.map(|_| ())
        }
        Command::Zoom { tab, action } => handle.zoom(to_core(tab), action).await,
        Command::ReopenClosed => match window {
            Some(window) => handle.reopen_closed_tab_in(window).await.map(|_| ()),
            None => handle.reopen_closed_tab().await.map(|_| ()),
        },
        Command::ReopenClosedEntry(entry) => match window {
            Some(window) => handle.reopen_closed_entry(window, entry).await.map(|_| ()),
            None => Ok(()),
        },
        Command::MoveTab { tab, index } => handle.move_tab(to_core(tab), index).await,
        Command::SetPinned { tab, pinned } => handle.set_pinned(to_core(tab), pinned).await,
        Command::SetMuted { tab, muted } => handle.set_muted(to_core(tab), muted).await,
        Command::ExitFullscreen(id) => handle.exit_fullscreen(to_core(id)).await,
    }
}
