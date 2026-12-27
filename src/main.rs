use std::io::IsTerminal;

use clap::{CommandFactory, Parser};
use ghost::cli::{Cli, LaunchPlan};

fn main() {
    let cli = Cli::parse();

    match cli.launch_plan(
        std::io::stdin().is_terminal(),
        std::io::stdout().is_terminal(),
    ) {
        LaunchPlan::ShowHelp => {
            println!("{}", Cli::command().render_long_help());
        }
        LaunchPlan::Run(_request) => {
            eprintln!("ghost is not implemented yet");
        }
    }
}
