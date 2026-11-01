//! Headless demo driving app-core with the mock engine.
//!
//! Usage: `oxira-cli [--profile <dir>] <demo|tabs|open <input>|history <query>|search-engines|search-engine ...|privacy-mode ...|blocked|filters update|downloads|download ...|downloads-dir [path]>`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use app_core::{
    AppError, Browser, BrowserConfig, BrowserHandle, Lifecycle, ListOutcome, PrivacyMode,
    ResourceMode, SearchChoice, TabInfo, Url,
};
use engine_mock::MockEngine;

const USAGE: &str = "usage: oxira-cli [--profile <dir>] <command>\n\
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
downloads-dir [path]   print or set the downloads folder (absolute path)";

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
}

/// Parse the arguments after the program name: `(profile, command)`.
fn parse(args: &[String]) -> Option<(PathBuf, Command)> {
    let mut rest = args;
    let mut profile = None;
    if let [flag, dir, tail @ ..] = rest
        && flag == "--profile"
    {
        profile = Some(PathBuf::from(dir));
        rest = tail;
    }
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
                eprintln!("oxira: {err}");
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
        _ => return None,
    };
    Some((profile.unwrap_or_else(default_profile), command))
}

fn parse_privacy_mode(text: &str) -> Option<PrivacyMode> {
    match text.parse() {
        Ok(mode) => Some(mode),
        Err(err) => {
            eprintln!("oxira: {err}");
            None
        }
    }
}

fn default_profile() -> PathBuf {
    std::env::var_os("HOME").map_or_else(
        || PathBuf::from("./oxira-profile"),
        |home| PathBuf::from(home).join("Library/Application Support/Oxira"),
    )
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

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((profile, command)) = parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let mut config = BrowserConfig::new(profile);
    config.resource_tick = None;
    // A one-shot command touches the network only for `filters update`.
    config.filter_auto_update = false;
    let started = Browser::start(config, |sink| Arc::new(MockEngine::new(sink))).await;
    let (handle, report) = match started {
        Ok(started) => started,
        Err(err) => {
            eprintln!("oxira: {err}");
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
            eprintln!("oxira: {err}");
            if matches!(
                err,
                AppError::InvalidSearchTemplate(_)
                    | AppError::InvalidPrivacy(_)
                    | AppError::InvalidDownloadsDir(_)
            ) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
