//! Headless demo driving app-core with the mock engine.
//!
//! Usage: `tower-cli [--profile <dir> | --profile-name <name> | --private] [--profiles-root <dir>] <demo|tabs|open <input>|history <query>|search-engines|search-engine ...|privacy-mode ...|blocked|filters update|downloads|download ...|downloads-dir [path]|profiles ...|settings ...>`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use app_core::{
    AppError, Browser, BrowserConfig, BrowserHandle, Lifecycle, ListOutcome, PrivacyMode,
    ResourceMode, SearchChoice, TabInfo, Url,
};
use core_profiles::{PrivateProfile, Profile, ProfileId, ProfileRegistry};
use engine_mock::MockEngine;

const USAGE: &str = "usage: tower-cli [options] <command>\n\
options (before the command; at most one of the first three):\n  \
--profile <dir>        use this data directory directly (no profile registry)\n  \
--profile-name <name>  use the profile with this name (default: the default profile)\n  \
--private              use a throw-away profile that writes nothing to the profiles folder\n  \
--profiles-root <dir>  profile registry folder (default: ~/Library/Application Support/Tower Browser)\n\
commands:\n  demo              open three sites, print the tabs\n  \
tabs              print the restored tabs\n  \
open <input>      open a URL, domain or search words\n  \
history <query>   search the history\n  \
resource-mode [m] print or set the resource mode (performance|balanced|aggressive|custom:...)\n  \
memory            print engine memory per process\n  \
stress <n> <mb>   open n tabs and reclaim memory down to a budget of mb MiB\n  \
privacy-mode      print the default privacy mode and every site override\n  \
privacy-mode default <strict|balanced|off>   set the default mode\n  \
privacy-mode <host> <strict|balanced|off|clear>   set or remove a site override\n  \
blocked           print blocked requests: the total and per tab\n  \
filters update [--force]   download the filter lists now (the only command that uses the network)\n  \
downloads         list downloads: <id> <state> <received>/<total|?> <file> <path>\n  \
download start <url>   start a download (the demo engine has none, so it fails)\n  \
download pause|resume|cancel <id>   control a download by its id\n  \
downloads-dir [path]   print or set the downloads folder (absolute path)\n  \
profiles list     list profiles; the default is marked with *\n  \
profiles create <name>   create a profile\n  \
profiles rename <name> <new-name>   rename a profile\n  \
profiles delete <name>   delete a profile and its data (not the default while others exist)\n  \
profiles default <name>  make a profile the default\n  \
settings list     print every setting: key, value, default\n  \
settings get <key>       print one setting\n  \
settings set <key> <value>   change a setting (validated)\n  \
settings reset <key>     restore a setting to its default\n\
(profiles commands take a profile name or id)";

const MIB: u64 = 1024 * 1024;

/// A parsed command line.
enum Command {
    Demo,
    Tabs,
    Open(String),
    History(String),
    SearchEngines,
    SetSearchEngine(SearchChoice),
    ShowResourceMode,
    SetResourceMode(ResourceMode),
    Memory,
    Stress { tabs: usize, budget_mb: u64 },
    ShowPrivacy,
    SetPrivacy(Option<String>, PrivacyMode),
    ClearPrivacy(String),
    Blocked,
    UpdateFilters { force: bool },
    Downloads,
    StartDownload(Url),
    PauseDownload(i64),
    ResumeDownload(i64),
    CancelDownload(i64),
    ShowDownloadsDir,
    SetDownloadsDir(PathBuf),
    Profiles(ProfilesCommand),
    SettingsList,
    SettingsGet(String),
    SettingsSet(String, String),
    SettingsReset(String),
}

/// Profile registry commands; they never start the browser.
enum ProfilesCommand {
    List,
    Create(String),
    Rename(String, String),
    Delete(String),
    SetDefault(String),
}

/// Where the data of this run lives.
enum Selection {
    /// Default profile of the registry.
    Default,
    /// Explicit data directory (`--profile`).
    Dir(PathBuf),
    /// Registry profile by name.
    Named(String),
    /// Throw-away profile.
    Private,
}

/// Global options before the command.
struct Options {
    selection: Selection,
    root: Option<PathBuf>,
}

/// Parse the global options; returns them and the rest of the arguments.
fn parse_options(args: &[String]) -> Option<(Options, &[String])> {
    let mut rest = args;
    let mut selection = None;
    let mut root = None;
    loop {
        match rest {
            [flag, value, tail @ ..] if flag == "--profile" => {
                set_selection(&mut selection, Selection::Dir(PathBuf::from(value)))?;
                rest = tail;
            }
            [flag, value, tail @ ..] if flag == "--profile-name" => {
                set_selection(&mut selection, Selection::Named(value.clone()))?;
                rest = tail;
            }
            [flag, tail @ ..] if flag == "--private" => {
                set_selection(&mut selection, Selection::Private)?;
                rest = tail;
            }
            [flag, value, tail @ ..] if flag == "--profiles-root" => {
                if root.replace(PathBuf::from(value)).is_some() {
                    eprintln!("tower: --profiles-root given twice");
                    return None;
                }
                rest = tail;
            }
            _ => break,
        }
    }
    let selection = selection.unwrap_or(Selection::Default);
    Some((Options { selection, root }, rest))
}

fn set_selection(slot: &mut Option<Selection>, value: Selection) -> Option<()> {
    if slot.replace(value).is_some() {
        eprintln!("tower: use only one of --profile, --profile-name and --private");
        return None;
    }
    Some(())
}

/// Parse the arguments after the program name.
fn parse(args: &[String]) -> Option<(Options, Command)> {
    let (options, rest) = parse_options(args)?;
    let (name, tail) = rest.split_first()?;
    let command = match (name.as_str(), tail) {
        ("demo", []) => Command::Demo,
        ("tabs", []) => Command::Tabs,
        ("open", words) if !words.is_empty() => Command::Open(words.join(" ")),
        ("history", words) if !words.is_empty() => Command::History(words.join(" ")),
        ("search-engines", []) => Command::SearchEngines,
        ("search-engine", [id]) if id != "custom" => {
            Command::SetSearchEngine(SearchChoice::BuiltIn(id.clone()))
        }
        ("search-engine", [custom, name, template]) if custom == "custom" => {
            Command::SetSearchEngine(SearchChoice::Custom {
                name: name.clone(),
                template: template.clone(),
            })
        }
        ("resource-mode", []) => Command::ShowResourceMode,
        ("resource-mode", [mode]) => match mode.parse() {
            Ok(mode) => Command::SetResourceMode(mode),
            Err(err) => {
                eprintln!("tower: {err}");
                return None;
            }
        },
        ("memory", []) => Command::Memory,
        ("stress", [n, budget]) => Command::Stress {
            tabs: n.parse().ok().filter(|n| *n > 0)?,
            budget_mb: budget.parse().ok()?,
        },
        ("privacy-mode", []) => Command::ShowPrivacy,
        ("privacy-mode", [target, mode]) if target == "default" => {
            Command::SetPrivacy(None, parse_privacy_mode(mode)?)
        }
        ("privacy-mode", [host, clear]) if clear == "clear" => Command::ClearPrivacy(host.clone()),
        ("privacy-mode", [host, mode]) => {
            Command::SetPrivacy(Some(host.clone()), parse_privacy_mode(mode)?)
        }
        ("blocked", []) => Command::Blocked,
        ("filters", [update]) if update == "update" => Command::UpdateFilters { force: false },
        ("filters", [update, force]) if update == "update" && force == "--force" => {
            Command::UpdateFilters { force: true }
        }
        ("downloads", []) => Command::Downloads,
        ("download", [sub, url]) if sub == "start" => Command::StartDownload(Url::parse(url).ok()?),
        ("download", [sub, id]) if sub == "pause" => Command::PauseDownload(id.parse().ok()?),
        ("download", [sub, id]) if sub == "resume" => Command::ResumeDownload(id.parse().ok()?),
        ("download", [sub, id]) if sub == "cancel" => Command::CancelDownload(id.parse().ok()?),
        ("downloads-dir", []) => Command::ShowDownloadsDir,
        ("downloads-dir", [path]) => Command::SetDownloadsDir(PathBuf::from(path)),
        ("profiles", [sub]) if sub == "list" => Command::Profiles(ProfilesCommand::List),
        ("profiles", [sub, name]) if sub == "create" => {
            Command::Profiles(ProfilesCommand::Create(name.clone()))
        }
        ("profiles", [sub, name, new]) if sub == "rename" => {
            Command::Profiles(ProfilesCommand::Rename(name.clone(), new.clone()))
        }
        ("profiles", [sub, name]) if sub == "delete" => {
            Command::Profiles(ProfilesCommand::Delete(name.clone()))
        }
        ("profiles", [sub, name]) if sub == "default" => {
            Command::Profiles(ProfilesCommand::SetDefault(name.clone()))
        }
        ("settings", [sub]) if sub == "list" => Command::SettingsList,
        ("settings", [sub, key]) if sub == "get" => Command::SettingsGet(key.clone()),
        ("settings", [sub, key, value]) if sub == "set" => {
            Command::SettingsSet(key.clone(), value.clone())
        }
        ("settings", [sub, key]) if sub == "reset" => Command::SettingsReset(key.clone()),
        _ => return None,
    };
    if matches!(command, Command::Profiles(_)) && !matches!(options.selection, Selection::Default) {
        eprintln!("tower: profiles commands take no profile option");
        return None;
    }
    Some((options, command))
}

fn parse_privacy_mode(text: &str) -> Option<PrivacyMode> {
    match text.parse() {
        Ok(mode) => Some(mode),
        Err(err) => {
            eprintln!("tower: {err}");
            None
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// The registry root: `--profiles-root`, else the platform default.
fn registry_root(options: &Options) -> Result<PathBuf, String> {
    options
        .root
        .clone()
        .or_else(core_profiles::default_root)
        .ok_or_else(|| "no profiles folder: pass --profiles-root <dir>".to_owned())
}

/// Find a profile by name, or by id when no name matches.
fn find_profile(registry: &ProfileRegistry, text: &str) -> Result<Profile, String> {
    registry
        .find_by_name(text)
        .or_else(|| {
            let id = ProfileId::parse(text)?;
            registry.list().into_iter().find(|p| p.id == id)
        })
        .ok_or_else(|| format!("no profile named {text:?}"))
}

/// Run a profiles command; the error is the message to print (exit 2).
fn run_profiles(root: PathBuf, command: ProfilesCommand) -> Result<(), String> {
    let mut registry = ProfileRegistry::open(root).map_err(|e| e.to_string())?;
    match command {
        ProfilesCommand::List => {
            let default = registry.default_profile().map(|p| p.id);
            for p in registry.list() {
                let mark = if Some(&p.id) == default.as_ref() {
                    '*'
                } else {
                    ' '
                };
                println!("{mark} {}  {}", p.id, p.name);
            }
        }
        ProfilesCommand::Create(name) => {
            let p = registry
                .create(&name, now_ms())
                .map_err(|e| e.to_string())?;
            println!("created profile {}  {}", p.id, p.name);
        }
        ProfilesCommand::Rename(name, new) => {
            let p = find_profile(&registry, &name)?;
            registry.rename(&p.id, &new).map_err(|e| e.to_string())?;
            println!("renamed profile {} to {}", p.name, new.trim());
        }
        ProfilesCommand::Delete(name) => {
            let p = find_profile(&registry, &name)?;
            registry.delete(&p.id).map_err(|e| e.to_string())?;
            println!("deleted profile {}", p.name);
        }
        ProfilesCommand::SetDefault(name) => {
            let p = find_profile(&registry, &name)?;
            registry.set_default(&p.id).map_err(|e| e.to_string())?;
            println!("default profile: {}", p.name);
        }
    }
    Ok(())
}

fn print_setting(s: &app_core::SettingInfo) {
    println!("{}\t{}\t{}", s.key, s.value, s.default);
}

fn print_tabs(tabs: &[TabInfo]) {
    for (index, tab) in tabs.iter().enumerate() {
        println!("{index} {:?} {} {}", tab.lifecycle, tab.url, tab.title);
    }
}

async fn run(handle: &BrowserHandle, command: Command) -> Result<(), AppError> {
    match command {
        Command::Demo => {
            let before = handle.tabs().await?;
            let home = match before.as_slice() {
                [only] if only.url.as_str() == "about:blank" => Some(only.id),
                _ => None,
            };
            for url in [
                "https://example.com",
                "https://rust-lang.org",
                "https://github.com",
            ] {
                handle.open_tab(url, true).await?;
            }
            if let Some(id) = home {
                handle.close_tab(id).await?;
            }
            print_tabs(&handle.tabs().await?);
        }
        Command::Tabs => print_tabs(&handle.tabs().await?),
        Command::Open(input) => {
            handle.open_tab(&input, true).await?;
            print_tabs(&handle.tabs().await?);
        }
        Command::SearchEngines => {
            let current = handle.search_engine().await?;
            let mut found = false;
            for e in handle.search_engines() {
                let is_current = current == SearchChoice::BuiltIn(e.id.to_owned());
                found |= is_current;
                let mark = if is_current { '*' } else { ' ' };
                println!("{mark} {}  {}  {}", e.id, e.name, e.template);
            }
            if !found {
                println!("* custom  {}  {}", current.name(), current.template());
            }
        }
        Command::SetSearchEngine(choice) => {
            handle.set_search_engine(choice.clone()).await?;
            println!("search engine: {}", choice.name());
        }
        Command::ShowResourceMode => println!("{}", handle.resource_mode().await?),
        Command::SetResourceMode(mode) => {
            handle.set_resource_mode(mode).await?;
            println!("resource mode: {mode}");
        }
        Command::Memory => {
            handle.run_resource_tick().await?;
            match handle.memory_report().await? {
                Some(report) => {
                    for p in &report.processes {
                        let views: Vec<String> = p.views.iter().map(|v| v.0.to_string()).collect();
                        println!(
                            "{:?} {} MiB views [{}]",
                            p.kind,
                            p.bytes / MIB,
                            views.join(",")
                        );
                    }
                    println!("total {} MiB", report.total_bytes() / MIB);
                }
                None => println!("no memory report"),
            }
        }
        Command::Stress { tabs, budget_mb } => stress(handle, tabs, budget_mb).await?,
        Command::ShowPrivacy => {
            println!("default {}", handle.privacy_mode(None).await?);
            for (host, mode) in handle.privacy_overrides().await? {
                println!("{host} {mode}");
            }
        }
        Command::SetPrivacy(host, mode) => {
            handle.set_privacy_mode(host.as_deref(), mode).await?;
            println!(
                "privacy mode {}: {mode}",
                host.as_deref().unwrap_or("default")
            );
        }
        Command::ClearPrivacy(host) => {
            handle.clear_privacy_mode(&host).await?;
            println!("privacy mode {host}: cleared");
        }
        Command::Blocked => {
            let (total, per_tab) = handle.blocked_counts().await?;
            println!("total {total}");
            let tabs = handle.tabs().await?;
            for (index, tab) in tabs.iter().enumerate() {
                let count = per_tab
                    .iter()
                    .find(|(id, _)| *id == tab.id)
                    .map_or(0, |(_, n)| *n);
                println!("{index} {count} {}", tab.url);
            }
        }
        Command::UpdateFilters { force } => {
            let report = handle.update_filters(force).await?;
            for (id, outcome) in &report.lists {
                match outcome {
                    ListOutcome::Updated => println!("{id}: updated"),
                    ListOutcome::NotModified => println!("{id}: not modified"),
                    ListOutcome::Skipped => println!("{id}: skipped (fetched less than 24 h ago)"),
                    ListOutcome::Failed(why) => println!("{id}: failed: {why}"),
                    other => println!("{id}: {other:?}"),
                }
            }
            println!(
                "engine rebuilt: {}",
                if report.engine_rebuilt { "yes" } else { "no" }
            );
            if let Some(why) = &report.engine_error {
                println!("engine error: {why}");
            }
        }
        Command::Downloads => {
            for d in handle.downloads(100).await? {
                let total = d.total.map_or_else(|| "?".to_owned(), |t| t.to_string());
                let path = d
                    .path
                    .as_ref()
                    .map_or_else(|| "-".to_owned(), |p| p.display().to_string());
                println!(
                    "{} {} {}/{} {} {}",
                    d.row_id,
                    d.state.as_str(),
                    d.received,
                    total,
                    d.file_name,
                    path
                );
            }
        }
        Command::StartDownload(url) => {
            handle.start_download(&url).await?;
            println!("download started: {url}");
        }
        Command::PauseDownload(id) => {
            handle.pause_download(id).await?;
            println!("download {id}: pause requested");
        }
        Command::ResumeDownload(id) => {
            handle.resume_download(id).await?;
            println!("download {id}: resume requested");
        }
        Command::CancelDownload(id) => {
            handle.cancel_download(id).await?;
            println!("download {id}: cancel requested");
        }
        Command::ShowDownloadsDir => println!("{}", handle.downloads_dir().await?.display()),
        Command::SetDownloadsDir(path) => {
            handle.set_downloads_dir(&path).await?;
            println!("downloads folder: {}", path.display());
        }
        Command::Profiles(_) => {}
        Command::SettingsList => {
            for s in handle.list_settings().await? {
                print_setting(&s);
            }
        }
        Command::SettingsGet(key) => print_setting(&handle.get_setting(&key).await?),
        Command::SettingsSet(key, value) => print_setting(&handle.set_setting(&key, &value).await?),
        Command::SettingsReset(key) => print_setting(&handle.reset_setting(&key).await?),
        Command::History(query) => {
            for entry in handle.search_history(&query, 20).await? {
                println!(
                    "{} {} ({} visits)",
                    entry.url, entry.title, entry.visit_count
                );
            }
        }
    }
    Ok(())
}

/// Total of the last memory report in MiB (0 when there is none).
async fn total_mib(handle: &BrowserHandle) -> Result<u64, AppError> {
    Ok(handle
        .memory_report()
        .await?
        .map_or(0, |r| r.total_bytes() / MIB))
}

/// Open `tabs` tabs and reclaim memory down to `budget_mb`; the previous mode is restored
/// afterwards, also when a step fails.
async fn stress(handle: &BrowserHandle, tabs: usize, budget_mb: u64) -> Result<(), AppError> {
    let previous = handle.resource_mode().await?;
    let result = stress_run(handle, tabs, budget_mb).await;
    let restored = handle.set_resource_mode(previous).await;
    result.and(restored)
}

async fn stress_run(handle: &BrowserHandle, tabs: usize, budget_mb: u64) -> Result<(), AppError> {
    for i in 1..=tabs {
        handle
            .open_tab(&format!("https://example.com/{i}"), true)
            .await?;
    }
    let mode: ResourceMode = format!("custom:{budget_mb}:0:none:0")
        .parse()
        .map_err(|_| AppError::InvalidSearchTemplate("bad budget".to_owned()))?;
    handle.set_resource_mode(mode).await?;
    handle.run_resource_tick().await?;
    let before = total_mib(handle).await?;
    let mut after = before;
    for _ in 0..10 {
        if after <= budget_mb {
            break;
        }
        handle.run_resource_tick().await?;
        after = total_mib(handle).await?;
    }
    let all = handle.tabs().await?;
    let count = |l: Lifecycle| all.iter().filter(|t| t.lifecycle == l).count();
    println!("total before: {before} MiB");
    println!("total after: {after} MiB");
    println!(
        "tabs: active {} background {} frozen {} discarded {}",
        count(Lifecycle::Active),
        count(Lifecycle::Background),
        count(Lifecycle::Frozen),
        count(Lifecycle::Discarded)
    );
    println!(
        "{}",
        if after <= budget_mb {
            "ok"
        } else {
            "over budget"
        }
    );
    Ok(())
}

/// The data directory of this run; the guard keeps a private profile alive.
fn data_dir(options: &Options) -> Result<(PathBuf, Option<PrivateProfile>), String> {
    match &options.selection {
        Selection::Dir(dir) => Ok((dir.clone(), None)),
        Selection::Private => {
            core_profiles::cleanup_stale_private_dirs();
            let private = PrivateProfile::new().map_err(|e| e.to_string())?;
            Ok((private.path().to_path_buf(), Some(private)))
        }
        Selection::Named(name) => {
            let registry =
                ProfileRegistry::open(registry_root(options)?).map_err(|e| e.to_string())?;
            let p = find_profile(&registry, name)?;
            Ok((registry.path(&p.id), None))
        }
        Selection::Default => {
            let mut registry =
                ProfileRegistry::open(registry_root(options)?).map_err(|e| e.to_string())?;
            let p = registry
                .ensure_default(now_ms())
                .map_err(|e| e.to_string())?;
            Ok((registry.path(&p.id), None))
        }
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((options, command)) = parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    if options.root.is_none()
        && matches!(options.selection, Selection::Default | Selection::Named(_))
    {
        core_profiles::migrate_default_root();
    }
    if let Command::Profiles(sub) = command {
        let result = registry_root(&options).and_then(|root| run_profiles(root, sub));
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("tower: {message}");
                ExitCode::from(2)
            }
        };
    }
    let (profile, _private_guard) = match data_dir(&options) {
        Ok(found) => found,
        Err(message) => {
            eprintln!("tower: {message}");
            return ExitCode::from(2);
        }
    };
    let mut config = BrowserConfig::new(profile);
    config.resource_tick = None;
    // A one-shot command touches the network only for `filters update`.
    config.filter_auto_update = false;
    let started = Browser::start(config, |sink| Arc::new(MockEngine::new(sink))).await;
    let (handle, report) = match started {
        Ok(started) => started,
        Err(err) => {
            eprintln!("tower: {err}");
            return ExitCode::FAILURE;
        }
    };
    if let Some(backup) = &report.recovered_db {
        println!(
            "notice: database was corrupt; backup saved to {}",
            backup.display()
        );
    }
    let result = run(&handle, command).await;
    let closed = handle.shutdown().await;
    match result.and(closed) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tower: {err}");
            if matches!(
                err,
                AppError::InvalidSearchTemplate(_)
                    | AppError::InvalidPrivacy(_)
                    | AppError::InvalidDownloadsDir(_)
                    | AppError::UnknownSetting(_)
                    | AppError::InvalidSetting { .. }
            ) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
