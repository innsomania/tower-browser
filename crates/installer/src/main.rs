//! `installer` command line. All logic lives in the library.

use std::process::ExitCode;

use installer::{InstallError, InstallOptions, Progress, install, parse_args};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cli = match parse_args(&args) {
        Ok(cli) => cli,
        Err(e) => {
            eprintln!("error: {e}");
            eprintln!("{}", installer::USAGE);
            return ExitCode::from(2);
        }
    };
    let mut opts = InstallOptions::production(cli.dest, cli.channel);
    opts.staging_base = cli.staging;
    opts.force = cli.force;
    opts.verify_signature = cli.verify_signature;

    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("error: cannot start runtime: {e}");
            return ExitCode::FAILURE;
        }
    };
    let result = runtime.block_on(install(&opts, &|p| println!("{}", describe(&p))));
    match result {
        Ok(_) => ExitCode::SUCCESS,
        Err(InstallError::NotNewer {
            installed,
            available,
        }) => {
            println!("already up to date (installed {installed}, available {available})");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn describe(p: &Progress) -> String {
    match p {
        Progress::Fetching => "fetching the signed update list".to_owned(),
        Progress::Downloading(kind) => format!("downloading {}", installer::kind_name(*kind)),
        Progress::Unpacking(kind) => format!("unpacking {}", installer::kind_name(*kind)),
        Progress::Installing => "installing".to_owned(),
        Progress::Done(version) => format!("done, version {version}"),
    }
}
