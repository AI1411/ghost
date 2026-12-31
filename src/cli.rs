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

fn parse_port(value: &str) -> Result<u16, &'static str> {
    value
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or("expected a TCP port from 1 to 65535\n\nUsage: ghost port <PORT>")
}

#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Scan development artifacts and listeners.
    Scan(ScanCommand),
    /// Show your TCP listeners on one port (1-65535).
    Port {
        #[arg(value_parser = parse_port)]
        port: u16,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Parser)]
pub struct ScanCommand {
    /// Skip this path and its descendants. Repeat for multiple paths.
    #[arg(long = "exclude", value_name = "PATH")]
    pub excludes: Vec<PathBuf>,
    /// Measure this project but prevent cleanup in it. Repeat for multiple projects.
    #[arg(long = "protect", value_name = "PATH")]
    pub protected: Vec<PathBuf>,
    /// Directories to scan instead of the current user's home.
    #[arg(value_name = "PATH")]
    pub paths: Vec<PathBuf>,
    /// Write one read-only scan to stdout without starting the TUI.
    #[arg(long)]
    pub json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScanOrigin {
    DefaultHome,
    ExplicitPaths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    pub protected: Vec<PathBuf>,
    pub excludes: Vec<PathBuf>,
    pub origin: ScanOrigin,
    pub paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchPlan {
    Run(ScanRequest),
    ShowHelp,
}

impl Cli {
    pub fn parse_from<I, T>(args: I) -> Self
    where
        I: IntoIterator<Item = T>,
        T: Into<std::ffi::OsString> + Clone,
    {
        <Self as Parser>::parse_from(args)
    }

    pub fn scan_request(&self) -> ScanRequest {
        let paths = match &self.command {
            Some(Command::Scan(command)) => command.paths.clone(),
            Some(Command::Port { .. }) | None => Vec::new(),
        };
        let origin = if paths.is_empty() {
            ScanOrigin::DefaultHome
        } else {
            ScanOrigin::ExplicitPaths
        };

        let excludes = match &self.command {
            Some(Command::Scan(command)) => command.excludes.clone(),
            _ => vec![],
        };
        ScanRequest {
            protected: match &self.command {
                Some(Command::Scan(command)) => command.protected.clone(),
                _ => vec![],
            },
            origin,
            paths,
            excludes,
        }
    }

    pub fn launch_plan(&self, stdin_is_tty: bool, stdout_is_tty: bool) -> LaunchPlan {
        if stdin_is_tty && stdout_is_tty {
            LaunchPlan::Run(self.scan_request())
        } else {
            LaunchPlan::ShowHelp
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::*;

    fn try_parse(args: &[&str]) -> Result<Cli, clap::Error> {
        <Cli as Parser>::try_parse_from(args)
    }

    #[test]
    fn bare_command_and_scan_produce_the_same_default_request() {
        let bare = Cli::parse_from(["ghost"]).scan_request();
        let scan = Cli::parse_from(["ghost", "scan"]).scan_request();

        assert_eq!(bare, scan);
        assert_eq!(bare.origin, ScanOrigin::DefaultHome);
        assert!(bare.paths.is_empty());
    }

    #[test]
    fn scan_keeps_explicit_paths_in_order() {
        let cli = Cli::parse_from(["ghost", "scan", "~/dev", "~/work"]);
        let request = cli.scan_request();

        assert_eq!(request.origin, ScanOrigin::ExplicitPaths);
        assert_eq!(
            request.paths,
            vec![PathBuf::from("~/dev"), PathBuf::from("~/work")]
        );
    }

    #[test]
    fn scan_accepts_blank_japanese_and_hyphen_prefixed_paths() {
        let cli = Cli::parse_from([
            "ghost",
            "scan",
            " ",
            "日本語/プロジェクト",
            "--",
            "-leading-hyphen",
        ]);

        assert_eq!(
            cli.scan_request().paths,
            vec![
                PathBuf::from(" "),
                PathBuf::from("日本語/プロジェクト"),
                PathBuf::from("-leading-hyphen")
            ]
        );
    }

    #[test]
    fn port_accepts_only_tcp_port_numbers() {
        for args in [
            vec!["ghost", "port"],
            vec!["ghost", "port", "0"],
            vec!["ghost", "port", "65536"],
            vec!["ghost", "port", "abc"],
        ] {
            assert!(try_parse(&args)
                .unwrap_err()
                .to_string()
                .contains("Usage: ghost port <PORT>"));
        }
        for port in [1, 3000, 65535] {
            assert_eq!(
                try_parse(&["ghost", "port", &port.to_string()])
                    .unwrap()
                    .command,
                Some(Command::Port { port })
            );
        }
    }

    #[test]
    fn unknown_option_is_rejected_before_launch() {
        let error = try_parse(&["ghost", "--unknown"]).expect_err("unknown option fails");

        assert_eq!(error.kind(), ErrorKind::UnknownArgument);
    }

    #[test]
    fn help_is_reported_by_clap() {
        let error = try_parse(&["ghost", "--help"]).expect_err("help is not a successful parse");

        assert_eq!(error.kind(), ErrorKind::DisplayHelp);
    }

    #[test]
    fn non_tty_launch_shows_help_without_running() {
        let cli = Cli::parse_from(["ghost"]);

        assert_eq!(cli.launch_plan(false, true), LaunchPlan::ShowHelp);
        assert_eq!(cli.launch_plan(true, false), LaunchPlan::ShowHelp);
        assert!(matches!(cli.launch_plan(true, true), LaunchPlan::Run(_)));
    }
}
