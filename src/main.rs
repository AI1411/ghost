use std::io::IsTerminal;

use clap::{CommandFactory, Parser};
use ghost::cli::{Cli, Command, LaunchPlan};

fn main() {
    let cli = Cli::parse();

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
