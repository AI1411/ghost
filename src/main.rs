use std::io::IsTerminal;

use clap::{CommandFactory, Parser};
use ghost::cli::{Cli, Command, LaunchPlan};

fn main() {
    let cli = Cli::parse();
    if matches!(&cli.command,Some(Command::Scan(scan)) if scan.json) {
        match ghost::json_report::write(cli.scan_request(), std::io::stdout().lock()) {
            Ok(0) => return,
            Ok(code) => std::process::exit(code),
            Err(error) => {
                eprintln!("ghost failed: {error}");
                std::process::exit(1);
            }
        }
    }

    match cli.launch_plan(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        LaunchPlan::ShowHelp => {
            println!("{}", Cli::command().render_long_help());
        }
        LaunchPlan::Run(request) => {
            let port = match cli.command {
                Some(Command::Port { port }) => Some(port),
                _ => None,
            };
            if let Err(error) = ghost::app_runner::run_with_port(request, port) {
                eprintln!("ghost failed: {error}");
                std::process::exit(1);
            }
        }
    }
}
