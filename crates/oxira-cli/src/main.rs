//! Headless demo driving app-core with the mock engine.
//!
//! Usage: `oxira-cli [--profile <dir>] <demo|tabs|open <input>|history <query>|search-engines|search-engine ...>`.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use app_core::{AppError, Browser, BrowserConfig, BrowserHandle, SearchChoice, TabInfo};
use engine_mock::MockEngine;

const USAGE: &str = "usage: oxira-cli [--profile <dir>] <command>\n\
commands:\n  demo              open three sites, print the tabs\n  \
tabs              print the restored tabs\n  \
open <input>      open a URL, domain or search words\n  \
history <query>   search the history";

/// A parsed command line.
enum Command {
    Demo,
    Tabs,
    Open(String),
    History(String),
    SearchEngines,
    SetSearchEngine(SearchChoice),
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
        _ => return None,
    };
    Some((profile.unwrap_or_else(default_profile), command))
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

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((profile, command)) = parse(&args) else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let started = Browser::start(BrowserConfig::new(profile), |sink| {
        Arc::new(MockEngine::new(sink))
    })
    .await;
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
            if matches!(err, AppError::InvalidSearchTemplate(_)) {
                ExitCode::from(2)
            } else {
                ExitCode::FAILURE
            }
        }
    }
}
