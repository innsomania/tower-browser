//! The suggestion rows of the address bar's panel and of the Launchpad's typed results (⌘K,
//! `PopMode::Launchpad`), without Slint: which rows they show and in
//! what order, how rows from different sources are merged and de-duplicated,
//! what ↑/↓ and Enter do, and the background worker that fetches history and
//! web suggestions.
//!
//! Rows, in this order, at most [`MAX_ROWS`]:
//! 1. the "what Enter does" row: go to the address, or search for the text;
//! 2. open tabs that match ("Switch to tab"), at most 3 unless room is left,
//!    never a page that a matching bookmark shows;
//! 3. bookmarks that match, newest first, at most 3 unless room is left (a
//!    bookmarked address shows once, as a bookmark row);
//! 4. history matches, best first, never an address that a tab or a bookmark
//!    already shows;
//! 5. the chosen search engine's suggestions (search rows).
//!
//! With the address field empty (the text deleted, or Cmd+Option+B) there is
//! no first row: the panel lists all bookmarks, newest first, up to
//! [`MAX_ROWS`] ([`Panel::show_all`]); ↑/↓ and Enter work on those rows.
//!
//! Answers carry the sequence number of the text they were asked for; the
//! panel drops an answer whose number is not the latest ([`Panel::on_history`],
//! [`Panel::on_web`]). The worker ([`spawn_worker`]) keeps at most one web
//! request in flight and cancels it when newer text arrives.
//!
//! Two panels use all of this: the address field's (a [`Panel`] whose rows
//! decide what Enter does in the current tab) and the Launchpad's (a second
//! [`Panel`] with its own sequence numbers, so an answer meant for one is never
//! taken by the other). The ranking, merging, limits, debounce and the
//! `search.suggestions` setting are the same code for both. They differ only in
//! what a chosen row does: [`search_action`] switches to an open tab, and opens
//! everything else in a NEW tab, so the Launchpad never replaces the page the
//! user is on. The worker only reads history and bookmarks and asks the engine's
//! suggestions, the same in every kind of window; nothing here writes anything.

use std::collections::HashSet;
use std::time::Duration;

use app_core::{Bookmark, BrowserHandle, HistoryEntry, input_is_address};
use engine_api::Favicon;
use tokio::sync::watch;

use crate::view_model::{TabId, TabView, short_domain};

/// Most rows the panel shows.
pub const MAX_ROWS: usize = 8;
/// Open-tab, bookmark and history rows are limited to this many each while others wait for room.
const SOFT_CAP: usize = 3;
/// How many history matches the worker asks for.
pub const HISTORY_LIMIT: usize = 20;
/// How many bookmark matches the worker asks for.
pub const BOOKMARK_LIMIT: usize = 20;
/// Quiet time after the last keystroke before a web request is sent.
pub const DEBOUNCE: Duration = Duration::from_millis(150);

/// What a row is, for its icon and its right-hand label.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// First row, typed text is an address.
    Go,
    /// First row, typed text is search words.
    Search,
    /// An open tab: Enter switches to it.
    Tab,
    /// A bookmarked page: Enter opens it in the current tab.
    Bookmark,
    /// A page from the history.
    History,
    /// A suggestion of the search engine.
    Web,
}

/// What opening a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Navigate the active tab; the text goes through the same rules as Enter in the field.
    Open(String),
    /// Activate this open tab.
    Switch(TabId),
}

/// One row of the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub kind: RowKind,
    /// First line.
    pub title: String,
    /// Second line (short URL); empty for search rows.
    pub subtitle: String,
    /// Right-hand label ("Switch to tab", the engine's name, …).
    pub hint: String,
    /// Text the address field shows while this row is selected.
    pub fill: String,
    pub action: Action,
    /// The site's icon when an open tab of that site has one; else a line icon by kind.
    pub favicon: Option<Favicon>,
}

/// What Enter or a click on a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Submit this text as if typed in the field and Enter pressed.
    Open(String),
    /// Switch to this open tab.
    Switch(TabId),
}

/// What choosing a typed result row of the Launchpad does ([`search_action`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchAction {
    /// Switch to this open tab.
    Switch(TabId),
    /// Open this address or search text in a new tab after the active one.
    NewTab(String),
    /// Nothing to do (a row without text).
    Nothing,
}

/// What Enter or a click on a typed result row of the Launchpad does: an open tab row
/// switches to that tab; every other row (go to the address, search the web, a
/// bookmark, a history page, a web suggestion) opens in a NEW tab after the
/// active one, because the Launchpad opens from any page and must not
/// replace it. Blank text does nothing.
#[must_use]
pub fn search_action(choice: Choice) -> SearchAction {
    match choice {
        Choice::Switch(id) => SearchAction::Switch(id),
        Choice::Open(text) if text.trim().is_empty() => SearchAction::Nothing,
        Choice::Open(text) => SearchAction::NewTab(text.trim().to_owned()),
    }
}

/// A request for the worker: answers for `text`, tagged with `seq`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub seq: u64,
    pub text: String,
}

/// The local part of an answer: what the history and the bookmarks hold for
/// the text, and the chosen search engine's name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Local {
    pub entries: Vec<HistoryEntry>,
    pub bookmarks: Vec<Bookmark>,
    pub engine: String,
}

/// An answer from the worker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// History and bookmark matches (local, fast) and the name of the chosen
    /// search engine. For empty text `bookmarks` holds every bookmark and
    /// `entries` is empty.
    History {
        seq: u64,
        entries: Vec<HistoryEntry>,
        bookmarks: Vec<Bookmark>,
        engine: String,
    },
    /// The search engine's suggestions (may be empty).
    Web { seq: u64, items: Vec<String> },
}

/// Where the panel sits in the window, in logical pixels (`design/tokens.md`
/// Launchpad's results; the row height and paddings are mirrored in `ui/shell.slint`).
pub mod layout {
    /// Distance of the panel's top edge from the window's top edge.
    pub const TOP: f64 = 84.0;
    /// Widest the panel gets.
    pub const MAX_WIDTH: f64 = 600.0;
    /// Room kept free at the window's left and right edge.
    pub const SIDE_MARGIN: f64 = 20.0;
    pub const PAD_TOP: f64 = 6.0;
    pub const PAD_BOTTOM: f64 = 8.0;
    pub const PAD_SIDE: f64 = 8.0;
    pub const ROW_HEIGHT: f64 = 44.0;

    /// Panel width in a window `window_width` wide.
    #[must_use]
    pub fn width(window_width: f64) -> f64 {
        (window_width - 2.0 * SIDE_MARGIN).clamp(0.0, MAX_WIDTH)
    }

    /// Panel height for `rows` rows; none for no rows.
    #[must_use]
    #[allow(clippy::cast_precision_loss)]
    pub fn height(rows: usize) -> f64 {
        if rows == 0 {
            0.0
        } else {
            PAD_TOP + rows as f64 * ROW_HEIGHT + PAD_BOTTOM
        }
    }

    /// Left edge of the panel in a window `window_width` wide (centred).
    #[must_use]
    pub fn left(window_width: f64) -> f64 {
        (window_width - width(window_width)) / 2.0
    }

    /// The row under the point (`x`, `y` from the panel's top-left corner), if
    /// the point is on a row.
    #[must_use]
    pub fn row_at(x: f64, y: f64, panel_width: f64, rows: usize) -> Option<usize> {
        let inside = x >= PAD_SIDE && x < panel_width - PAD_SIDE;
        let below = y - PAD_TOP;
        if !inside || below < 0.0 {
            return None;
        }
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let index = (below / ROW_HEIGHT) as usize;
        (index < rows).then_some(index)
    }
}

/// The row a click opens: the mouse-up must land on the row the mouse-down
/// started on. Hovering, a press that moved away, or a press outside never
/// opens a row.
#[must_use]
pub fn release_row(pressed: Option<usize>, released_on: Option<usize>) -> Option<usize> {
    match (pressed, released_on) {
        (Some(a), Some(b)) if a == b => Some(a),
        _ => None,
    }
}

/// `https://www.example.com/a/` as `example.com/a`: no scheme, no `www.`, no
/// trailing slash. Text that is not a URL comes back trimmed.
#[must_use]
pub fn short_url(url: &str) -> String {
    let url = url.trim();
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    let rest = rest.strip_prefix("www.").unwrap_or(rest);
    rest.trim_end_matches('/').to_owned()
}

/// Key for "is this the same address": case-insensitive scheme-less form
/// without `www.`, trailing slash or fragment.
fn same_address_key(url: &str) -> String {
    let short = short_url(url.split('#').next().unwrap_or(url));
    short.to_lowercase()
}

/// Every whitespace-separated token of `text` occurs in one of `fields` (ignoring case).
fn matches_all(text: &str, fields: &[&str]) -> bool {
    let fields: Vec<String> = fields.iter().map(|f| f.to_lowercase()).collect();
    text.split_whitespace().all(|token| {
        let token = token.to_lowercase();
        fields.iter().any(|f| f.contains(&token))
    })
}

/// History order: visits, discounted by age (half weight after two weeks).
fn history_score(entry: &HistoryEntry, now_ms: i64) -> f64 {
    #[allow(clippy::cast_precision_loss)]
    let age_days = ((now_ms - entry.last_visit).max(0) as f64) / 86_400_000.0;
    f64::from(entry.visit_count.max(1)) / (1.0 + age_days / 14.0)
}

/// What the rows are built from.
pub struct Sources<'a> {
    pub tabs: &'a [TabView],
    pub active: Option<TabId>,
    pub history: &'a [HistoryEntry],
    pub bookmarks: &'a [Bookmark],
    pub web: &'a [String],
    /// Display name of the chosen search engine.
    pub engine: &'a str,
    /// Now, Unix milliseconds (for history ageing).
    pub now_ms: i64,
}

/// The favicon of any open tab on the same site as `url`.
fn favicon_for(url: &str, tabs: &[TabView]) -> Option<Favicon> {
    let domain = short_domain(url);
    if domain.is_empty() {
        return None;
    }
    tabs.iter()
        .filter(|t| t.favicon.is_some() && short_domain(&t.url) == domain)
        .find_map(|t| t.favicon.clone())
}

/// The first row: what Enter does with `text`.
fn enter_row(text: &str, engine: &str) -> Row {
    let text = text.trim();
    if input_is_address(text) {
        Row {
            kind: RowKind::Go,
            title: short_url(text),
            subtitle: String::new(),
            hint: "Open".to_owned(),
            fill: text.to_owned(),
            action: Action::Open(text.to_owned()),
            favicon: None,
        }
    } else {
        Row {
            kind: RowKind::Search,
            title: text.to_owned(),
            subtitle: String::new(),
            hint: engine.to_owned(),
            fill: text.to_owned(),
            action: Action::Open(text.to_owned()),
            favicon: None,
        }
    }
}

/// One bookmark as a row.
fn bookmark_row(b: &Bookmark, tabs: &[TabView]) -> Option<Row> {
    let url = b.url.as_ref()?.as_str();
    let title = b.title.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(Row {
        kind: RowKind::Bookmark,
        title: if title.is_empty() {
            short_url(url)
        } else {
            title
        },
        subtitle: short_url(url),
        hint: "Bookmark".to_owned(),
        fill: url.to_owned(),
        action: Action::Open(url.to_owned()),
        favicon: favicon_for(url, tabs),
    })
}

/// Bookmarks newest first (the order of the list and of the group).
fn newest_first(bookmarks: &[Bookmark]) -> Vec<&Bookmark> {
    let mut all: Vec<&Bookmark> = bookmarks.iter().collect();
    all.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
    all
}

/// The rows for the typed `text`. Empty text lists all bookmarks, newest
/// first, up to [`MAX_ROWS`], with no first row.
#[must_use]
pub fn build_rows(text: &str, src: &Sources) -> Vec<Row> {
    let text = text.trim();
    if text.is_empty() {
        let mut seen = HashSet::new();
        return newest_first(src.bookmarks)
            .into_iter()
            .filter(|b| {
                b.url
                    .as_ref()
                    .is_some_and(|u| seen.insert(same_address_key(u.as_str())))
            })
            .filter_map(|b| bookmark_row(b, src.tabs))
            .take(MAX_ROWS)
            .collect();
    }
    let first = enter_row(text, src.engine);
    let typed_key = same_address_key(text);

    // Bookmarks that match, newest first, one per address, nothing the first
    // row opens.
    let mut bm_seen: HashSet<String> = HashSet::new();
    if matches!(first.kind, RowKind::Go) {
        bm_seen.insert(typed_key.clone());
    }
    let bookmarks: Vec<&Bookmark> = newest_first(src.bookmarks)
        .into_iter()
        .filter(|b| {
            b.url.as_ref().is_some_and(|u| {
                matches_all(text, &[&b.title, u.as_str()])
                    && bm_seen.insert(same_address_key(u.as_str()))
            })
        })
        .collect();
    let bookmarked: HashSet<String> = bookmarks
        .iter()
        .filter_map(|b| b.url.as_ref().map(|u| same_address_key(u.as_str())))
        .collect();

    // Open tabs that match, the active one left out; a title or site that
    // starts with the first word comes first.
    let first_word = text.split_whitespace().next().unwrap_or("").to_lowercase();
    let mut tabs: Vec<&TabView> = src
        .tabs
        .iter()
        .filter(|t| Some(t.id) != src.active && !t.url.is_empty())
        .filter(|t| matches_all(text, &[&t.display_title(), &t.url]))
        .filter(|t| !bookmarked.contains(&same_address_key(&t.url)))
        .collect();
    tabs.sort_by_key(|t| {
        let starts = t.display_title().to_lowercase().starts_with(&first_word)
            || short_url(&t.url).to_lowercase().starts_with(&first_word);
        !starts
    });

    // History: best first, nothing a tab or a bookmark already shows, nothing
    // the first row opens.
    let mut seen: HashSet<String> = src.tabs.iter().map(|t| same_address_key(&t.url)).collect();
    seen.extend(bookmarked);
    if matches!(first.kind, RowKind::Go) {
        seen.insert(typed_key);
    }
    let mut history: Vec<&HistoryEntry> = src.history.iter().collect();
    history.sort_by(|a, b| {
        history_score(b, src.now_ms)
            .total_cmp(&history_score(a, src.now_ms))
            .then(b.last_visit.cmp(&a.last_visit))
    });
    let history: Vec<&HistoryEntry> = history
        .into_iter()
        .filter(|h| seen.insert(same_address_key(h.url.as_str())))
        .collect();

    // Web suggestions: not the typed text itself, no repeats.
    let mut said: HashSet<String> = HashSet::from([text.to_lowercase()]);
    let web: Vec<&String> = src
        .web
        .iter()
        .filter(|w| said.insert(w.trim().to_lowercase()))
        .collect();

    // Room: 7 rows after the first. Tabs, bookmarks and history up to 3 each
    // (in that order, while room lasts), web gets the rest, then unused room
    // goes back to bookmarks, history and tabs.
    let room = MAX_ROWS - 1;
    let mut take_tabs = tabs.len().min(SOFT_CAP).min(room);
    let mut take_bookmarks = bookmarks.len().min(SOFT_CAP).min(room - take_tabs);
    let mut take_history = history
        .len()
        .min(SOFT_CAP)
        .min(room - take_tabs - take_bookmarks);
    let take_web = web
        .len()
        .min(room - take_tabs - take_bookmarks - take_history);
    let mut spare = room - take_tabs - take_bookmarks - take_history - take_web;
    let more = spare.min(bookmarks.len() - take_bookmarks);
    take_bookmarks += more;
    spare -= more;
    let more = spare.min(history.len() - take_history);
    take_history += more;
    spare -= more;
    take_tabs += spare.min(tabs.len() - take_tabs);

    let mut rows = vec![first];
    for t in tabs.into_iter().take(take_tabs) {
        rows.push(Row {
            kind: RowKind::Tab,
            title: t.display_title(),
            subtitle: short_url(&t.url),
            hint: "Switch to tab".to_owned(),
            fill: t.url.clone(),
            action: Action::Switch(t.id),
            favicon: t.favicon.clone(),
        });
    }
    for b in bookmarks.into_iter().take(take_bookmarks) {
        rows.extend(bookmark_row(b, src.tabs));
    }
    for h in history.into_iter().take(take_history) {
        let url = h.url.as_str();
        let title = h.title.split_whitespace().collect::<Vec<_>>().join(" ");
        rows.push(Row {
            kind: RowKind::History,
            title: if title.is_empty() {
                short_url(url)
            } else {
                title
            },
            subtitle: short_url(url),
            hint: "History".to_owned(),
            fill: url.to_owned(),
            action: Action::Open(url.to_owned()),
            favicon: favicon_for(url, src.tabs),
        });
    }
    for w in web.into_iter().take(take_web) {
        rows.push(Row {
            kind: RowKind::Web,
            title: w.clone(),
            subtitle: String::new(),
            hint: "Search".to_owned(),
            fill: w.clone(),
            action: Action::Open(w.clone()),
            favicon: None,
        });
    }
    rows
}

/// The state of the panel while the user types.
#[derive(Debug, Default)]
pub struct Panel {
    /// What the user typed last (what ↑ back to the first row restores).
    typed: String,
    open: bool,
    seq: u64,
    engine: String,
    history: Vec<HistoryEntry>,
    bookmarks: Vec<Bookmark>,
    web: Vec<String>,
    rows: Vec<Row>,
    selected: usize,
    hovered: Option<usize>,
}

impl Panel {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A panel whose sequence numbers start at `base`. Windows get different
    /// bases, so an answer meant for one window's panel is never accepted by
    /// another's (answers are matched by exact sequence number).
    #[must_use]
    pub fn with_seq_base(base: u64) -> Self {
        Self {
            seq: base,
            ..Self::default()
        }
    }

    /// Whether the panel is showing.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.open
    }

    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    #[must_use]
    pub fn hovered(&self) -> Option<usize> {
        self.hovered
    }

    /// Display name of the search engine, once the first answer told it.
    #[must_use]
    pub fn engine(&self) -> &str {
        &self.engine
    }

    /// The user typed `text`. Starts a new query (returned, to send to the
    /// worker) and shows the rows that need no waiting; empty text closes the
    /// panel. Web rows of the previous text that still start with the new text
    /// stay until the new answer replaces them.
    pub fn type_text(
        &mut self,
        text: &str,
        tabs: &[TabView],
        active: Option<TabId>,
        now_ms: i64,
    ) -> Option<Request> {
        let text = text.trim();
        if text.is_empty() {
            self.close();
            return None;
        }
        self.open = true;
        self.seq += 1;
        self.typed = text.to_owned();
        self.history.clear();
        self.bookmarks.clear();
        let prefix = text.to_lowercase();
        self.web.retain(|w| w.to_lowercase().starts_with(&prefix));
        self.selected = 0;
        self.hovered = None;
        self.rebuild(tabs, active, now_ms);
        Some(Request {
            seq: self.seq,
            text: text.to_owned(),
        })
    }

    /// The address field is empty (text deleted, or Cmd+Option+B): shows the
    /// list of all bookmarks, newest first. Returns the query for the worker.
    /// Rows appear when its answer arrives.
    pub fn show_all(&mut self, tabs: &[TabView], active: Option<TabId>, now_ms: i64) -> Request {
        self.open = true;
        self.seq += 1;
        self.typed.clear();
        self.history.clear();
        self.bookmarks.clear();
        self.web.clear();
        self.selected = 0;
        self.hovered = None;
        self.rebuild(tabs, active, now_ms);
        Request {
            seq: self.seq,
            text: String::new(),
        }
    }

    /// Whether the panel shows the bookmark list (open, nothing typed): there
    /// is no first row, so the selection works on the rows themselves.
    #[must_use]
    pub fn is_list(&self) -> bool {
        self.open && self.typed.is_empty()
    }

    /// Hides the panel and forgets everything (Esc, Enter, focus loss, tab switch).
    /// Answers still on their way are dropped, because the sequence moves on.
    pub fn close(&mut self) {
        if self.open || !self.rows.is_empty() {
            self.seq += 1;
        }
        self.open = false;
        self.typed.clear();
        self.history.clear();
        self.bookmarks.clear();
        self.web.clear();
        self.rows.clear();
        self.selected = 0;
        self.hovered = None;
    }

    /// Rebuilds the rows after the tabs changed (title, icon, closed tab).
    pub fn refresh(&mut self, tabs: &[TabView], active: Option<TabId>, now_ms: i64) {
        if self.open {
            self.rebuild(tabs, active, now_ms);
        }
    }

    /// History answer; false (nothing changed) when it is for older text.
    pub fn on_history(
        &mut self,
        seq: u64,
        local: Local,
        tabs: &[TabView],
        active: Option<TabId>,
        now_ms: i64,
    ) -> bool {
        if !self.open || seq != self.seq {
            return false;
        }
        self.history = local.entries;
        self.bookmarks = local.bookmarks;
        self.engine = local.engine;
        self.rebuild(tabs, active, now_ms);
        true
    }

    /// Web answer; false (nothing changed) when it is for older text.
    pub fn on_web(
        &mut self,
        seq: u64,
        items: Vec<String>,
        tabs: &[TabView],
        active: Option<TabId>,
        now_ms: i64,
    ) -> bool {
        if !self.open || seq != self.seq {
            return false;
        }
        self.web = items;
        self.rebuild(tabs, active, now_ms);
        true
    }

    /// Rebuilds the rows. The selection stays on the same row when it is still
    /// there (same action), else on the first row.
    fn rebuild(&mut self, tabs: &[TabView], active: Option<TabId>, now_ms: i64) {
        let keep = self.rows.get(self.selected).map(|r| r.action.clone());
        let src = Sources {
            tabs,
            active,
            history: &self.history,
            bookmarks: &self.bookmarks,
            web: &self.web,
            engine: &self.engine,
            now_ms,
        };
        self.rows = build_rows(&self.typed, &src);
        // The first row is always where typing leaves the selection.
        self.selected = match keep {
            Some(action) if self.selected > 0 => self
                .rows
                .iter()
                .position(|r| r.action == action)
                .unwrap_or(0),
            _ => 0,
        };
        if self.hovered.is_some_and(|h| h >= self.rows.len()) {
            self.hovered = None;
        }
    }

    /// ↑ (`-1`) or ↓ (`1`): moves the selection, wrapping at both ends.
    /// Returns the text the address field shows now: the typed text on the
    /// first row, else the selected row's URL or search text. `None` when the
    /// panel is closed.
    pub fn step(&mut self, delta: i32) -> Option<String> {
        if !self.open || self.rows.is_empty() {
            return None;
        }
        let len = i64::try_from(self.rows.len()).unwrap_or(1);
        let now = i64::try_from(self.selected).unwrap_or(0);
        let next = (now + i64::from(delta)).rem_euclid(len);
        self.selected = usize::try_from(next).unwrap_or(0);
        Some(self.field_text())
    }

    /// The text the address field shows for the selection.
    #[must_use]
    pub fn field_text(&self) -> String {
        match self.rows.get(self.selected) {
            Some(row) if self.selected > 0 || self.is_list() => row.fill.clone(),
            _ => self.typed.clone(),
        }
    }

    /// The pointer is over row `row` (or none).
    pub fn set_hover(&mut self, row: Option<usize>) {
        self.hovered = row.filter(|r| *r < self.rows.len());
    }

    /// What Enter does. `field` is the field's text: on the first row it is
    /// submitted as typed (the normal Enter rules), on another row the row decides.
    #[must_use]
    pub fn choose(&self, field: &str) -> Choice {
        if self.open && (self.selected > 0 || self.is_list()) && !self.rows.is_empty() {
            return self.choose_row(self.selected, field);
        }
        Choice::Open(field.to_owned())
    }

    /// What clicking row `index` does; a missing row submits `field`.
    #[must_use]
    pub fn choose_row(&self, index: usize, field: &str) -> Choice {
        match self.rows.get(index).map(|r| &r.action) {
            Some(Action::Switch(id)) => Choice::Switch(*id),
            Some(Action::Open(text)) => Choice::Open(text.clone()),
            None => Choice::Open(field.to_owned()),
        }
    }
}

/// Sends requests to the worker; the latest one wins.
#[derive(Clone)]
pub struct RequestSender {
    tx: watch::Sender<Option<Request>>,
}

impl RequestSender {
    /// Queue `request`; an older one that has not started is replaced.
    pub fn send(&self, request: Request) {
        let _ = self.tx.send(Some(request));
    }
}

/// Starts the worker on the current tokio runtime. For every request it
/// answers with the history matches right away, then (after [`DEBOUNCE`]) with
/// the search engine's suggestions. A newer request cancels what is still
/// running for the older one, so at most one web request is in flight. Both
/// answers go to `sink`; the caller checks the sequence numbers.
pub fn spawn_worker(
    handle: BrowserHandle,
    sink: impl Fn(Reply) + Send + Sync + 'static,
) -> RequestSender {
    let (tx, mut rx) = watch::channel::<Option<Request>>(None);
    tokio::spawn(async move {
        loop {
            if rx.changed().await.is_err() {
                return;
            }
            let Some(request) = rx.borrow_and_update().clone() else {
                continue;
            };
            answer(&handle, &mut rx, &request, &sink).await;
        }
    });
    RequestSender { tx }
}

/// Answers one request; stops early when a newer one arrives (it stays marked
/// as unseen, so the worker loop picks it up next).
async fn answer(
    handle: &BrowserHandle,
    rx: &mut watch::Receiver<Option<Request>>,
    request: &Request,
    sink: &impl Fn(Reply),
) {
    let seq = request.seq;
    // The empty text is the bookmark list: local and quick, no web request.
    if request.text.trim().is_empty() {
        if let Ok(bookmarks) = handle.bookmarks().await {
            let engine = handle.search_engine().await.map(|c| c.name());
            sink(Reply::History {
                seq,
                entries: Vec::new(),
                bookmarks,
                engine: engine.unwrap_or_default(),
            });
        }
        return;
    }
    // History is a quick local query, so it is not cancelled.
    if let Ok(entries) = handle.search_history(&request.text, HISTORY_LIMIT).await {
        let engine = match handle.search_engine().await {
            Ok(choice) => choice.name(),
            Err(_) => String::new(),
        };
        // Matched by the first word; the panel filters by all of them.
        let word = request.text.split_whitespace().next().unwrap_or_default();
        let bookmarks = handle
            .search_bookmarks(word, BOOKMARK_LIMIT)
            .await
            .unwrap_or_default();
        sink(Reply::History {
            seq,
            entries,
            bookmarks,
            engine,
        });
    }
    // Quiet time first: another keystroke starts over (the loop sees `changed`).
    tokio::select! {
        biased;
        _ = rx.changed() => { rx.mark_changed(); return; }
        () = tokio::time::sleep(DEBOUNCE) => {}
    }
    tokio::select! {
        biased;
        _ = rx.changed() => rx.mark_changed(),
        items = handle.suggestions(&request.text) => {
            if let Ok(items) = items {
                sink(Reply::Web { seq, items });
            }
        }
    }
}

/// Decides when the suggestion panel animates in: only when it goes from no rows to rows,
/// never while the rows change. The host waits and hands the ticket back.
#[derive(Debug, Default)]
pub struct RowsMotion {
    shown: bool,
    ticket: u64,
}

impl RowsMotion {
    /// The panel now has `count` rows: a ticket when it just appeared.
    pub fn rows(&mut self, count: usize) -> Option<u64> {
        let shown = count > 0;
        if shown == self.shown {
            return None;
        }
        self.shown = shown;
        self.ticket += 1;
        shown.then_some(self.ticket)
    }

    /// Whether the appearance behind `ticket` is still the current one.
    #[must_use]
    pub fn due(&self, ticket: u64) -> bool {
        self.shown && ticket == self.ticket
    }
}

#[cfg(test)]
mod panel_motion_tests {
    use super::RowsMotion;

    #[test]
    fn panel_animates_only_when_rows_appear() {
        let mut motion = RowsMotion::default();
        assert_eq!(motion.rows(0), None);
        let ticket = motion.rows(3).expect("appeared");
        assert_eq!(motion.rows(5), None);
        assert!(motion.due(ticket));
        assert_eq!(motion.rows(0), None);
        assert!(!motion.due(ticket));
        let again = motion.rows(1).expect("appeared again");
        assert!(!motion.due(ticket));
        assert!(motion.due(again));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_api::Url;

    fn tab(id: TabId, title: &str, url: &str) -> TabView {
        TabView {
            title: title.into(),
            url: url.into(),
            ..TabView::blank(id)
        }
    }

    fn hist(url: &str, title: &str, visits: u32, last_visit: i64) -> HistoryEntry {
        HistoryEntry {
            url: Url::parse(url).unwrap(),
            title: title.into(),
            visit_count: visits,
            last_visit,
        }
    }

    const NOW: i64 = 1_800_000_000_000;
    const DAY: i64 = 86_400_000;

    fn rows(
        text: &str,
        tabs: &[TabView],
        active: Option<TabId>,
        history: &[HistoryEntry],
        web: &[&str],
    ) -> Vec<Row> {
        rows_with(text, tabs, active, history, &[], web)
    }

    fn mark(id: i64, title: &str, url: &str, created_at: i64) -> Bookmark {
        Bookmark {
            id: app_core::BookmarkId(id),
            parent: None,
            kind: app_core::BookmarkKind::Bookmark,
            title: title.into(),
            url: Some(Url::parse(url).unwrap()),
            position: 0,
            created_at,
        }
    }

    fn rows_with(
        text: &str,
        tabs: &[TabView],
        active: Option<TabId>,
        history: &[HistoryEntry],
        bookmarks: &[Bookmark],
        web: &[&str],
    ) -> Vec<Row> {
        let web: Vec<String> = web.iter().map(|s| (*s).to_owned()).collect();
        build_rows(
            text,
            &Sources {
                tabs,
                active,
                history,
                bookmarks,
                web: &web,
                engine: "DuckDuckGo",
                now_ms: NOW,
            },
        )
    }

    fn kinds(rows: &[Row]) -> Vec<RowKind> {
        rows.iter().map(|r| r.kind).collect()
    }

    #[test]
    fn a_row_opens_only_when_released_on_the_row_that_was_pressed() {
        assert_eq!(release_row(Some(2), Some(2)), Some(2));
        assert_eq!(release_row(Some(2), Some(3)), None);
        assert_eq!(release_row(Some(2), None), None);
        assert_eq!(release_row(None, Some(2)), None);
        assert_eq!(release_row(None, None), None);
    }

    #[test]
    fn panel_geometry() {
        assert!((layout::width(1100.0) - 600.0).abs() < f64::EPSILON);
        assert!((layout::width(480.0) - 440.0).abs() < f64::EPSILON);
        assert!((layout::width(30.0)).abs() < f64::EPSILON);
        assert!((layout::left(1100.0) - 250.0).abs() < f64::EPSILON);
        assert!((layout::height(0)).abs() < f64::EPSILON);
        assert!((layout::height(8) - (6.0 + 8.0 * 44.0 + 8.0)).abs() < f64::EPSILON);
    }

    #[test]
    fn rows_are_found_by_position() {
        let w = 600.0;
        assert_eq!(layout::row_at(100.0, 5.0, w, 4), None);
        assert_eq!(layout::row_at(100.0, 6.0, w, 4), Some(0));
        assert_eq!(layout::row_at(100.0, 49.9, w, 4), Some(0));
        assert_eq!(layout::row_at(100.0, 50.0, w, 4), Some(1));
        assert_eq!(layout::row_at(100.0, 6.0 + 4.0 * 44.0 - 0.1, w, 4), Some(3));
        assert_eq!(layout::row_at(100.0, 6.0 + 4.0 * 44.0, w, 4), None);
        assert_eq!(layout::row_at(7.0, 20.0, w, 4), None);
        assert_eq!(layout::row_at(593.0, 20.0, w, 4), None);
        assert_eq!(layout::row_at(8.0, 20.0, w, 4), Some(0));
    }

    #[test]
    fn short_url_drops_scheme_www_and_trailing_slash() {
        assert_eq!(short_url("https://www.example.com/"), "example.com");
        assert_eq!(short_url("http://a.test/x/y/"), "a.test/x/y");
        assert_eq!(short_url("  example.com  "), "example.com");
        assert_eq!(short_url("rust lang"), "rust lang");
    }

    #[test]
    fn empty_text_has_no_rows_without_bookmarks() {
        assert!(rows("", &[], None, &[], &[]).is_empty());
        assert!(rows("   ", &[], None, &[], &[]).is_empty());
    }

    #[test]
    fn empty_text_lists_all_bookmarks_newest_first() {
        let marks = [
            mark(1, "Old", "https://old.example/", 10),
            mark(3, "New", "https://new.example/", 30),
            mark(2, "Mid", "https://mid.example/", 20),
        ];
        let r = rows_with("", &[], None, &[], &marks, &["ignored"]);
        let titles: Vec<_> = r.iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["New", "Mid", "Old"]);
        assert!(r.iter().all(|r| r.kind == RowKind::Bookmark));
        assert_eq!(r[0].hint, "Bookmark");
        assert_eq!(r[0].action, Action::Open("https://new.example/".into()));
        // At most MAX_ROWS rows.
        let many: Vec<Bookmark> = (0..20)
            .map(|i| mark(i, "b", &format!("https://x{i}.example/"), i))
            .collect();
        assert_eq!(rows_with("", &[], None, &[], &many, &[]).len(), MAX_ROWS);
    }

    #[test]
    fn bookmark_group_sits_between_tabs_and_history() {
        let tabs = [
            tab(1, "Home", "https://home.test/"),
            tab(2, "Wiki tab", "https://wiki.test/tab"),
        ];
        let marks = [mark(1, "Wiki saved", "https://wiki.test/saved", 5)];
        let h = [hist("https://wiki.test/history", "Wiki history", 2, NOW)];
        let r = rows_with("wiki", &tabs, Some(1), &h, &marks, &["wiki web"]);
        assert_eq!(
            kinds(&r),
            [
                RowKind::Search,
                RowKind::Tab,
                RowKind::Bookmark,
                RowKind::History,
                RowKind::Web
            ]
        );
        assert_eq!(r[2].hint, "Bookmark");
        assert_eq!(r[2].fill, "https://wiki.test/saved");
    }

    #[test]
    fn a_bookmarked_address_shows_once_as_a_bookmark() {
        let tabs = [
            tab(1, "Home", "https://home.test/"),
            tab(2, "Wiki", "https://wiki.test/page"),
        ];
        let marks = [
            mark(1, "Wiki", "https://wiki.test/page", 5),
            mark(2, "Wiki again", "https://www.wiki.test/page/", 6),
        ];
        let h = [hist("https://wiki.test/page", "Wiki", 9, NOW)];
        let r = rows_with("wiki", &tabs, Some(1), &h, &marks, &[]);
        assert_eq!(kinds(&r), [RowKind::Search, RowKind::Bookmark]);
        assert_eq!(r[1].title, "Wiki again");
    }

    #[test]
    fn bookmarks_must_match_every_word_and_keep_the_room_limit() {
        let marks: Vec<Bookmark> = (0..6)
            .map(|i| mark(i, "rust page", &format!("https://r{i}.example/"), i))
            .collect();
        let r = rows_with("rust page", &[], None, &[], &marks, &[]);
        // Soft cap 3, then spare room goes back to bookmarks.
        assert_eq!(r.len(), 1 + 6);
        assert!(rows_with("rust zzz", &[], None, &[], &marks, &[]).len() == 1);
        // Tabs, bookmarks and history together never exceed MAX_ROWS.
        let tabs: Vec<TabView> = (2..8)
            .map(|i| tab(i, "rust t", &format!("https://t{i}.example/")))
            .collect();
        let h: Vec<HistoryEntry> = (0..6)
            .map(|i| hist(&format!("https://h{i}.example/"), "rust h", 1, NOW))
            .collect();
        let r = rows_with("rust", &tabs, Some(1), &h, &marks, &["rust w"]);
        assert_eq!(r.len(), MAX_ROWS);
    }

    #[test]
    fn list_mode_selects_bookmark_rows_and_enter_opens_them() {
        let tabs = [tab(1, "Home", "https://home.test/")];
        let mut p = Panel::new();
        let req = p.show_all(&tabs, Some(1), NOW);
        assert!(req.text.is_empty() && p.is_list());
        let marks = vec![
            mark(1, "A", "https://a.example/", 1),
            mark(2, "B", "https://b.example/", 2),
        ];
        assert!(p.on_history(
            req.seq,
            Local {
                bookmarks: marks,
                ..Local::default()
            },
            &tabs,
            Some(1),
            NOW
        ));
        assert_eq!(p.rows().len(), 2);
        // Enter on the first row opens the newest bookmark.
        assert_eq!(p.choose(""), Choice::Open("https://b.example/".into()));
        assert_eq!(p.step(1).as_deref(), Some("https://a.example/"));
        assert_eq!(p.choose(""), Choice::Open("https://a.example/".into()));
        // A stale answer is dropped; typing leaves list mode.
        assert!(!p.on_history(req.seq + 99, Local::default(), &tabs, Some(1), NOW));
        p.type_text("a", &tabs, Some(1), NOW);
        assert!(!p.is_list());
    }

    #[test]
    fn first_row_is_search_for_words_and_go_for_addresses() {
        let r = rows("rust book", &[], None, &[], &[]);
        assert_eq!(kinds(&r), [RowKind::Search]);
        assert_eq!(r[0].title, "rust book");
        assert_eq!(r[0].hint, "DuckDuckGo");
        assert_eq!(r[0].action, Action::Open("rust book".into()));

        let r = rows("example.com/a", &[], None, &[], &[]);
        assert_eq!(kinds(&r), [RowKind::Go]);
        assert_eq!(r[0].title, "example.com/a");
        assert_eq!(r[0].action, Action::Open("example.com/a".into()));

        let r = rows("https://www.example.com/", &[], None, &[], &[]);
        assert_eq!(r[0].kind, RowKind::Go);
        assert_eq!(r[0].title, "example.com");
    }

    #[test]
    fn order_is_enter_tabs_history_web() {
        let tabs = [
            tab(1, "Home", "https://home.test/"),
            tab(2, "Wikipedia", "https://en.wikipedia.org/"),
        ];
        let history = [hist("https://wikimedia.org/", "Wikimedia", 3, NOW - DAY)];
        let r = rows("wiki", &tabs, Some(1), &history, &["wikipedia", "wikihow"]);
        assert_eq!(
            kinds(&r),
            [
                RowKind::Search,
                RowKind::Tab,
                RowKind::History,
                RowKind::Web,
                RowKind::Web
            ]
        );
        assert_eq!(r[1].action, Action::Switch(2));
        assert_eq!(r[1].hint, "Switch to tab");
        assert_eq!(r[1].subtitle, "en.wikipedia.org");
        assert_eq!(r[2].fill, "https://wikimedia.org/");
        assert_eq!(r[3].fill, "wikipedia");
    }

    #[test]
    fn active_tab_and_non_matching_tabs_are_not_offered() {
        let tabs = [
            tab(1, "Wikipedia", "https://en.wikipedia.org/"),
            tab(2, "Other", "https://other.test/"),
            tab(3, "", ""),
        ];
        let r = rows("wiki", &tabs, Some(1), &[], &[]);
        assert_eq!(kinds(&r), [RowKind::Search]);
        let r = rows("wiki", &tabs, Some(2), &[], &[]);
        assert_eq!(kinds(&r), [RowKind::Search, RowKind::Tab]);
    }

    #[test]
    fn every_word_must_match_title_or_url() {
        let tabs = [tab(2, "Rust Book", "https://doc.rust-lang.org/book/")];
        assert_eq!(rows("rust book", &tabs, None, &[], &[]).len(), 2);
        assert_eq!(rows("rust BOOK lang", &tabs, None, &[], &[]).len(), 2);
        assert_eq!(rows("rust python", &tabs, None, &[], &[]).len(), 1);
    }

    #[test]
    fn history_never_repeats_an_open_tab_or_itself() {
        let tabs = [tab(2, "Wikipedia", "https://en.wikipedia.org/")];
        let history = [
            hist("https://en.wikipedia.org/", "Wikipedia", 9, NOW),
            hist("https://www.en.wikipedia.org", "Wikipedia again", 9, NOW),
            hist("https://de.wikipedia.org/#top", "Wikipedia DE", 2, NOW),
            hist("https://de.wikipedia.org/", "Wikipedia DE", 1, NOW - DAY),
        ];
        let r = rows("wikipedia", &tabs, Some(1), &history, &[]);
        let urls: Vec<&str> = r
            .iter()
            .filter(|r| r.kind == RowKind::History)
            .map(|r| r.fill.as_str())
            .collect();
        assert_eq!(urls, ["https://de.wikipedia.org/#top"]);
    }

    #[test]
    fn typed_address_is_not_repeated_by_history() {
        let history = [hist("https://example.com/", "Example", 5, NOW)];
        let r = rows("example.com", &[], None, &history, &[]);
        assert_eq!(kinds(&r), [RowKind::Go]);
    }

    #[test]
    fn history_is_ordered_by_visits_and_recency() {
        let history = [
            hist("https://old.test/", "Old", 10, NOW - 200 * DAY),
            hist("https://fresh.test/", "Fresh", 3, NOW - DAY),
            hist("https://often.test/", "Often", 30, NOW - 2 * DAY),
            hist("https://once.test/", "Once", 1, NOW - 40 * DAY),
        ];
        let r = rows("test", &[], None, &history, &[]);
        let order: Vec<&str> = r[1..].iter().map(|r| r.title.as_str()).collect();
        // Cap of three history rows when nothing else wants the room... but
        // unused room goes to history, so all four show.
        assert_eq!(order, ["Often", "Fresh", "Old", "Once"]);
    }

    #[test]
    fn web_rows_skip_the_typed_text_and_repeats() {
        let r = rows(
            "Wiki",
            &[],
            None,
            &[],
            &["wiki", "WIKI ", "wikipedia", "Wikipedia", "wikihow"],
        );
        let web: Vec<&str> = r
            .iter()
            .filter(|r| r.kind == RowKind::Web)
            .map(|r| r.title.as_str())
            .collect();
        assert_eq!(web, ["wikipedia", "wikihow"]);
    }

    #[test]
    fn at_most_eight_rows_and_web_gets_room() {
        let tabs: Vec<TabView> = (2..12)
            .map(|i| tab(i, &format!("wiki tab {i}"), &format!("https://t{i}.test/")))
            .collect();
        let history: Vec<HistoryEntry> = (0..10)
            .map(|i| hist(&format!("https://h{i}.test/"), &format!("wiki {i}"), 1, NOW))
            .collect();
        let web = ["w1", "w2", "w3", "w4", "w5", "w6"];
        let r = rows("wiki", &tabs, Some(1), &history, &web);
        assert_eq!(r.len(), MAX_ROWS);
        let count = |k| r.iter().filter(|r| r.kind == k).count();
        assert_eq!(count(RowKind::Search), 1);
        assert_eq!(count(RowKind::Tab), 3);
        assert_eq!(count(RowKind::History), 3);
        assert_eq!(count(RowKind::Web), 1);
    }

    #[test]
    fn unused_web_room_goes_to_history_then_tabs() {
        let tabs: Vec<TabView> = (2..12)
            .map(|i| tab(i, &format!("wiki tab {i}"), &format!("https://t{i}.test/")))
            .collect();
        let history: Vec<HistoryEntry> = (0..4)
            .map(|i| hist(&format!("https://h{i}.test/"), &format!("wiki {i}"), 1, NOW))
            .collect();
        let r = rows("wiki", &tabs, Some(1), &history, &[]);
        assert_eq!(r.len(), MAX_ROWS);
        let count = |k| r.iter().filter(|r| r.kind == k).count();
        assert_eq!(count(RowKind::History), 4);
        assert_eq!(count(RowKind::Tab), 3);
    }

    #[test]
    fn history_row_uses_an_open_tabs_icon_of_the_same_site() {
        let icon = Favicon {
            width: 1,
            height: 1,
            rgba: vec![1, 2, 3, 4].into(),
        };
        let mut open = tab(2, "Docs", "https://docs.test/a");
        open.favicon = Some(icon.clone());
        let history = [hist("https://docs.test/b", "Docs B", 1, NOW)];
        let r = rows("docs", &[open], Some(1), &history, &[]);
        let h = r.iter().find(|r| r.kind == RowKind::History).unwrap();
        assert_eq!(h.favicon, Some(icon));
        let r = rows("docs", &[], None, &history, &[]);
        assert_eq!(r[1].favicon, None);
    }

    fn panel_with(text: &str, web: &[&str]) -> (Panel, Vec<TabView>) {
        let tabs = vec![
            tab(1, "Home", "https://home.test/"),
            tab(2, "Wikipedia", "https://en.wikipedia.org/"),
        ];
        let mut panel = Panel::new();
        let req = panel.type_text(text, &tabs, Some(1), NOW).unwrap();
        assert!(panel.on_history(
            req.seq,
            Local {
                entries: vec![hist("https://wikimedia.org/", "Wikimedia", 3, NOW)],
                engine: "DuckDuckGo".into(),
                ..Local::default()
            },
            &tabs,
            Some(1),
            NOW,
        ));
        let web = web.iter().map(|s| (*s).to_owned()).collect();
        assert!(panel.on_web(req.seq, web, &tabs, Some(1), NOW));
        (panel, tabs)
    }

    #[test]
    fn typing_starts_a_numbered_query_and_shows_local_rows_at_once() {
        let tabs = vec![tab(2, "Wikipedia", "https://en.wikipedia.org/")];
        let mut p = Panel::new();
        let a = p.type_text("wi", &tabs, None, NOW).unwrap();
        let b = p.type_text("wik", &tabs, None, NOW).unwrap();
        assert_eq!((a.seq, b.seq, b.text.as_str()), (1, 2, "wik"));
        assert!(p.is_open());
        assert_eq!(kinds(p.rows()), [RowKind::Search, RowKind::Tab]);
        assert_eq!(p.selected(), 0);
        assert!(p.type_text("  ", &tabs, None, NOW).is_none());
        assert!(!p.is_open() && p.rows().is_empty());
    }

    #[test]
    fn stale_answers_are_dropped() {
        let tabs: Vec<TabView> = Vec::new();
        let mut p = Panel::new();
        let old = p.type_text("wi", &tabs, None, NOW).unwrap();
        let new = p.type_text("wik", &tabs, None, NOW).unwrap();
        assert!(!p.on_web(old.seq, vec!["wikipedia".into()], &tabs, None, NOW));
        assert!(!p.on_history(old.seq, Local::default(), &tabs, None, NOW));
        assert_eq!(p.rows().len(), 1);
        assert!(p.on_web(new.seq, vec!["wikipedia".into()], &tabs, None, NOW));
        assert_eq!(p.rows().len(), 2);
        // After closing, even the latest answer is dropped.
        p.close();
        assert!(!p.on_web(new.seq, vec!["wikihow".into()], &tabs, None, NOW));
        assert!(p.rows().is_empty());
    }

    #[test]
    fn earlier_web_rows_stay_while_they_still_match() {
        let tabs: Vec<TabView> = Vec::new();
        let mut p = Panel::new();
        let a = p.type_text("wi", &tabs, None, NOW).unwrap();
        assert!(p.on_web(
            a.seq,
            vec!["wikipedia".into(), "window".into()],
            &tabs,
            None,
            NOW
        ));
        assert_eq!(p.rows().len(), 3);
        p.type_text("wik", &tabs, None, NOW).unwrap();
        let titles: Vec<&str> = p.rows().iter().map(|r| r.title.as_str()).collect();
        assert_eq!(titles, ["wik", "wikipedia"]);
    }

    #[test]
    fn arrows_move_wrap_and_fill_the_field() {
        let (mut p, _) = panel_with("wiki", &["wikipedia"]);
        // Search, tab, history, web.
        assert_eq!(p.rows().len(), 4);
        assert_eq!(p.field_text(), "wiki");
        assert_eq!(p.step(1).as_deref(), Some("https://en.wikipedia.org/"));
        assert_eq!(p.step(1).as_deref(), Some("https://wikimedia.org/"));
        assert_eq!(p.step(1).as_deref(), Some("wikipedia"));
        // Past the last row: back to the first, which shows the typed text.
        assert_eq!(p.step(1).as_deref(), Some("wiki"));
        assert_eq!(p.selected(), 0);
        // Up from the first row: the last.
        assert_eq!(p.step(-1).as_deref(), Some("wikipedia"));
        assert_eq!(p.selected(), 3);
        p.close();
        assert_eq!(p.step(1), None);
    }

    #[test]
    fn enter_on_first_row_submits_the_field_as_typed() {
        let (p, _) = panel_with("wiki", &[]);
        assert_eq!(p.choose("wiki"), Choice::Open("wiki".into()));
        // The field is what counts on the first row, even if edited since.
        assert_eq!(p.choose("wiki x"), Choice::Open("wiki x".into()));
    }

    #[test]
    fn enter_on_other_rows_follows_the_row() {
        let (mut p, _) = panel_with("wiki", &["wikipedia"]);
        p.step(1);
        assert_eq!(p.choose("ignored"), Choice::Switch(2));
        p.step(1);
        assert_eq!(
            p.choose("ignored"),
            Choice::Open("https://wikimedia.org/".into())
        );
        p.step(1);
        assert_eq!(p.choose("ignored"), Choice::Open("wikipedia".into()));
    }

    #[test]
    fn the_search_panel_switches_to_tabs_and_opens_the_rest_in_a_new_tab() {
        let (p, _) = panel_with("wiki", &["wikipedia"]);
        // Row 0 is the first row (search), 1 an open tab, 2 history, 3 a web suggestion.
        assert_eq!(
            search_action(p.choose_row(0, "wiki")),
            SearchAction::NewTab("wiki".into())
        );
        assert_eq!(
            search_action(p.choose_row(1, "wiki")),
            SearchAction::Switch(2)
        );
        assert_eq!(
            search_action(p.choose_row(2, "wiki")),
            SearchAction::NewTab("https://wikimedia.org/".into())
        );
        assert_eq!(
            search_action(p.choose_row(3, "wiki")),
            SearchAction::NewTab("wikipedia".into())
        );
        // Blank text never opens anything.
        assert_eq!(
            search_action(Choice::Open("  ".into())),
            SearchAction::Nothing
        );
        assert_eq!(
            search_action(Choice::Open(" rust ".into())),
            SearchAction::NewTab("rust".into())
        );
    }

    #[test]
    fn the_search_panel_shows_no_rows_for_empty_text_and_drops_old_answers() {
        let tabs = [tab(2, "Wikipedia", "https://en.wikipedia.org/")];
        let mut p = Panel::with_seq_base(1 << 31);
        // Empty text: no rows, no request.
        assert!(p.type_text("  ", &tabs, Some(1), NOW).is_none());
        assert!(p.rows().is_empty());
        assert!(!p.is_open());
        // An answer for the first text is dropped once more text was typed.
        let first = p.type_text("wi", &tabs, Some(1), NOW).unwrap();
        let second = p.type_text("wiki", &tabs, Some(1), NOW).unwrap();
        assert!(second.seq > first.seq);
        assert!(!p.on_web(first.seq, vec!["old".into()], &tabs, Some(1), NOW));
        assert!(p.on_web(second.seq, vec!["wikipedia".into()], &tabs, Some(1), NOW));
        // Emptying the text clears the rows again (the hint shows).
        assert!(p.type_text("", &tabs, Some(1), NOW).is_none());
        assert!(p.rows().is_empty());
    }

    #[test]
    fn click_chooses_that_row_whatever_is_selected() {
        let (p, _) = panel_with("wiki", &["wikipedia"]);
        assert_eq!(p.choose_row(1, "wiki"), Choice::Switch(2));
        assert_eq!(p.choose_row(3, "wiki"), Choice::Open("wikipedia".into()));
        assert_eq!(p.choose_row(0, "wiki"), Choice::Open("wiki".into()));
        assert_eq!(p.choose_row(99, "wiki"), Choice::Open("wiki".into()));
    }

    #[test]
    fn hover_is_kept_within_the_rows() {
        let (mut p, _) = panel_with("wiki", &[]);
        p.set_hover(Some(1));
        assert_eq!(p.hovered(), Some(1));
        p.set_hover(Some(40));
        assert_eq!(p.hovered(), None);
        p.set_hover(None);
        assert_eq!(p.hovered(), None);
    }

    #[test]
    fn selection_survives_a_late_answer_when_its_row_is_still_there() {
        let tabs = vec![
            tab(1, "Home", "https://home.test/"),
            tab(2, "Wikipedia", "https://en.wikipedia.org/"),
        ];
        let mut p = Panel::new();
        let req = p.type_text("wiki", &tabs, Some(1), NOW).unwrap();
        p.step(1);
        assert_eq!(p.selected(), 1);
        // History arrives while the tab row is selected: it stays selected.
        p.on_history(
            req.seq,
            Local {
                entries: vec![hist("https://wikimedia.org/", "Wikimedia", 1, NOW)],
                engine: "DuckDuckGo".into(),
                ..Local::default()
            },
            &tabs,
            Some(1),
            NOW,
        );
        assert_eq!(p.selected(), 1);
        assert_eq!(p.choose("x"), Choice::Switch(2));
        // The tab closes: the selection falls back to the first row.
        p.refresh(&tabs[..1], Some(1), NOW);
        assert_eq!(p.selected(), 0);
    }

    #[test]
    fn typing_again_resets_the_selection() {
        let (mut p, tabs) = panel_with("wiki", &["wikipedia"]);
        p.step(1);
        p.step(1);
        p.type_text("wikip", &tabs, Some(1), NOW).unwrap();
        assert_eq!(p.selected(), 0);
        assert_eq!(p.field_text(), "wikip");
    }

    #[test]
    fn closing_moves_the_sequence_on_so_late_answers_fail() {
        let tabs: Vec<TabView> = Vec::new();
        let mut p = Panel::new();
        let req = p.type_text("a", &tabs, None, NOW).unwrap();
        p.close();
        assert!(!p.on_history(req.seq, Local::default(), &tabs, None, NOW));
        let again = p.type_text("a", &tabs, None, NOW).unwrap();
        assert!(again.seq > req.seq);
    }

    #[test]
    fn panels_with_different_bases_never_accept_each_others_answers() {
        let tabs: Vec<TabView> = Vec::new();
        let mut a = Panel::with_seq_base(1 << 32);
        let mut b = Panel::with_seq_base(2 << 32);
        let ra = a.type_text("wiki", &tabs, None, NOW).expect("a asks");
        let rb = b.type_text("wiki", &tabs, None, NOW).expect("b asks");
        assert_ne!(ra.seq, rb.seq);
        assert!(!b.on_web(ra.seq, vec!["wikipedia".into()], &tabs, None, NOW));
        assert!(a.on_web(ra.seq, vec!["wikipedia".into()], &tabs, None, NOW));
    }
}
