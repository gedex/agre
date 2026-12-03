mod hook;
mod install;
mod probe;

use std::path::PathBuf;
use std::process::ExitCode;

use agre_core::Tool;
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "agre", version, about = "Monitor, approve and answer coding-agent sessions from any of your devices")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run by the agent's hooks: reads the hook payload on stdin. Never fails the agent.
    Hook {
        #[arg(long)]
        tool: Tool,
    },
    /// Register agre's hooks with an agent (user-wide unless --project is given).
    Install(ScopeArgs),
    /// Remove agre's hooks, leaving every other hook in place.
    Uninstall(ScopeArgs),
}

#[derive(Args)]
struct ScopeArgs {
    #[arg(long)]
    tool: Tool,
    /// Install into this project's settings instead of the user-wide file.
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,
    /// Seconds a blocking hook (permission, question, stop) may wait for an answer.
    #[arg(long, default_value_t = 600)]
    timeout: u32,
    /// Print the resulting settings instead of writing them.
    #[arg(long)]
    dry_run: bool,
}

impl ScopeArgs {
    fn options(self) -> install::Options {
        install::Options {
            tool: self.tool,
            project: self.project,
            timeout: self.timeout,
            dry_run: self.dry_run,
        }
    }
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Hook { tool } => hook::run(tool),
        Command::Install(args) => report(install::install(args.options())),
        Command::Uninstall(args) => report(install::uninstall(args.options())),
    }
}

fn report(result: anyhow::Result<String>) -> ExitCode {
    match result {
        Ok(message) => {
            println!("{message}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("agre: {error:#}");
            ExitCode::FAILURE
        }
    }
}
