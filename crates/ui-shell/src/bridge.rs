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
//! Ids: the view-model's [`TabId`] is the number inside app-core's
//! [`CoreTabId`] ([`from_core`] / [`to_core`]). Ids are never reused within a
//! run; after a restart the restored tabs get fresh ones.

use app_core::{AppError, BrowserHandle, Lifecycle, TabId as CoreTabId, TabInfo};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::view_model::{Command, TabId, TabView, Update};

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
        can_go_back: info.can_go_back,
        can_go_forward: info.can_go_forward,
        favicon: info.favicon.clone(),
        zoom: info.zoom,
        find: info.find.map(|f| (f.count, f.active)),
        pinned: info.pinned,
        muted: info.muted,
        audible: info.audible,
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

/// Sends commands to a running bridge; cheap to clone, usable from any thread.
#[derive(Clone)]
pub struct CommandSender {
    tx: mpsc::UnboundedSender<Input>,
}

enum Input {
    Command(Command),
    Quit,
}

impl CommandSender {
    /// Queue a command. Ignored once the bridge has stopped.
    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Input::Command(command));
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
    /// Start the bridge on the current tokio runtime. `sink` gets every batch
    /// of updates (called on the bridge task; hop to the UI thread inside it).
    /// The current tab list is delivered first.
    pub fn spawn(handle: BrowserHandle, sink: impl FnMut(Vec<Update>) + Send + 'static) -> Self {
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

async fn run(
    handle: BrowserHandle,
    mut input: mpsc::UnboundedReceiver<Input>,
    mut sink: impl FnMut(Vec<Update>) + Send,
) -> Result<(), AppError> {
    let mut mirror = Mirror::default();
    let mut changes = handle.watch_tabs();
    let mut push = |infos: &[TabInfo], mirror: &mut Mirror| {
        let updates = mirror.diff(infos);
        if !updates.is_empty() {
            sink(updates);
        }
    };
    let first = changes.borrow_and_update().clone();
    push(&first, &mut mirror);
    loop {
        tokio::select! {
            item = input.recv() => match item {
                Some(Input::Command(command)) => {
                    if let Err(err) = execute(&handle, command).await {
                        eprintln!("oxira: {err}");
                    }
                    // Requests are answered in order, so this reflects the command.
                    if let Ok(tabs) = handle.tabs().await {
                        push(&tabs, &mut mirror);
                    }
                }
                Some(Input::Quit) | None => break,
            },
            changed = changes.changed() => {
                if changed.is_err() {
                    break;
                }
                let tabs = changes.borrow_and_update().clone();
                push(&tabs, &mut mirror);
            }
        }
    }
    handle.shutdown().await
}

/// Run one command against app-core.
async fn execute(handle: &BrowserHandle, command: Command) -> Result<(), AppError> {
    match command {
        Command::NewTab => handle.open_tab("", true).await.map(|_| ()),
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
        Command::Zoom { tab, action } => handle.zoom(to_core(tab), action).await,
        Command::ReopenClosed => handle.reopen_closed_tab().await.map(|_| ()),
        Command::MoveTab { tab, index } => handle.move_tab(to_core(tab), index).await,
        Command::SetPinned { tab, pinned } => handle.set_pinned(to_core(tab), pinned).await,
        Command::SetMuted { tab, muted } => handle.set_muted(to_core(tab), muted).await,
    }
}
