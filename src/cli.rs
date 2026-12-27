use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = "ghost",
    version,
    about = "Inspect development files and listening TCP servers"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Scan development artifacts and listeners.
    Scan(ScanCommand),
}

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
pub struct ScanCommand {
    /// Directories to scan instead of the current user's home.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
}

impl Cli {
    pub fn parse_from<I, T>(args: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        <Self as Parser>::parse_from(args)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scan_paths_without_touching_the_os() {
        let cli = Cli::parse_from(["ghost", "scan", "~/dev", "~/work"]);

        assert_eq!(
            cli.command,
            Some(Command::Scan(ScanCommand {
                paths: vec![PathBuf::from("~/dev"), PathBuf::from("~/work")]
            }))
        );
    }

    #[test]
    fn bare_command_has_no_scan_arguments() {
        let cli = Cli::parse_from(["ghost"]);

        assert_eq!(cli.command, None);
    }
}
