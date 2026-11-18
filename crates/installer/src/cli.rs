//! Plain command line parsing for the `installer` binary.

use std::path::PathBuf;

use core_update::Channel;

/// Usage text printed after an argument error.
pub const USAGE: &str = "usage: installer --dest <dir> [--channel stable|beta] \
[--staging <dir>] [--force] [--verify-signature]";

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cli {
    pub dest: PathBuf,
    pub channel: Channel,
    pub staging: Option<PathBuf>,
    pub force: bool,
    pub verify_signature: bool,
}

/// Argument errors.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum CliError {
    #[error("--dest <dir> is required")]
    MissingDest,
    #[error("unknown channel '{0}' (use stable or beta)")]
    BadChannel(String),
    #[error("{0} needs a value")]
    MissingValue(&'static str),
    #[error("unknown argument '{0}'")]
    Unknown(String),
}

/// Parses the arguments after the program name.
///
/// # Errors
/// [`CliError`] for a missing `--dest`, a bad channel, a flag without its
/// value, or an unknown argument.
pub fn parse_args(args: &[String]) -> Result<Cli, CliError> {
    let mut dest = None;
    let mut channel = Channel::Stable;
    let mut staging = None;
    let mut force = false;
    let mut verify_signature = false;
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.as_str() {
            "--dest" => dest = Some(value(&mut it, "--dest")?),
            "--staging" => staging = Some(value(&mut it, "--staging")?),
            "--channel" => {
                let v = it.next().ok_or(CliError::MissingValue("--channel"))?;
                channel = match v.as_str() {
                    "stable" => Channel::Stable,
                    "beta" => Channel::Beta,
                    other => return Err(CliError::BadChannel(other.to_owned())),
                };
            }
            "--force" => force = true,
            "--verify-signature" => verify_signature = true,
            other => return Err(CliError::Unknown(other.to_owned())),
        }
    }
    Ok(Cli {
        dest: dest.ok_or(CliError::MissingDest)?,
        channel,
        staging,
        force,
        verify_signature,
    })
}

fn value(it: &mut std::slice::Iter<'_, String>, flag: &'static str) -> Result<PathBuf, CliError> {
    match it.next() {
        Some(v) if !v.is_empty() => Ok(PathBuf::from(v)),
        _ => Err(CliError::MissingValue(flag)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn defaults_and_flags() {
        let cli = parse_args(&args(&["--dest", "/x"])).unwrap();
        assert_eq!(cli.dest, PathBuf::from("/x"));
        assert_eq!(cli.channel, Channel::Stable);
        assert!(!cli.force && !cli.verify_signature && cli.staging.is_none());
        let cli = parse_args(&args(&[
            "--dest",
            "/x",
            "--channel",
            "beta",
            "--staging",
            "/s",
            "--force",
            "--verify-signature",
        ]))
        .unwrap();
        assert_eq!(cli.channel, Channel::Beta);
        assert_eq!(cli.staging, Some(PathBuf::from("/s")));
        assert!(cli.force && cli.verify_signature);
    }

    #[test]
    fn missing_dest_is_an_error() {
        assert_eq!(parse_args(&args(&[])), Err(CliError::MissingDest));
        assert_eq!(parse_args(&args(&["--force"])), Err(CliError::MissingDest));
    }

    #[test]
    fn bad_channel_value_and_unknown_args() {
        assert_eq!(
            parse_args(&args(&["--dest", "/x", "--channel", "nightly"])),
            Err(CliError::BadChannel("nightly".to_owned()))
        );
        assert_eq!(
            parse_args(&args(&["--dest"])),
            Err(CliError::MissingValue("--dest"))
        );
        assert_eq!(
            parse_args(&args(&["--dest", "/x", "--channel"])),
            Err(CliError::MissingValue("--channel"))
        );
        assert_eq!(
            parse_args(&args(&["--dest", "/x", "--wat"])),
            Err(CliError::Unknown("--wat".to_owned()))
        );
    }
}
