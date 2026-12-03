mod hook;
mod install;
mod probe;
mod process;
mod run;
mod service;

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
    /// Run agred in the background, started at login (macOS).
    #[command(subcommand)]
    Service(ServiceCommand),
    /// Start an agent so agre can type prompts into it and interrupt it, e.g. `agre run claude`.
    Run {
        /// The agent command and its arguments.
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
}

#[derive(Subcommand)]
enum ServiceCommand {
    /// Start agred now and at every login; restarts it if it stops.
    Install {
        #[arg(long, default_value_t = 7878)]
        port: u16,
    },
    /// Stop agred and remove it from login.
    Uninstall,
    /// Show whether the agred service is running.
    Status,
}

#[derive(Args)]
struct ScopeArgs {
    #[arg(long)]
    tool: Tool,
    /// Install into this project's settings instead of the user-wide file.
    #[arg(long, value_name = "DIR")]
    project: Option<PathBuf>,
    /// Seconds a blocking hook (permission, question) may wait for an answer.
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
        Command::Run { command } => run::run(&command),
        Command::Service(ServiceCommand::Install { port }) => report(service::install(port)),
        Command::Service(ServiceCommand::Uninstall) => report(service::uninstall()),
        Command::Service(ServiceCommand::Status) => report(service::status()),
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
