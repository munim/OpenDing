use std::process::ExitCode;

use clap::Parser;
use opending_cli::{CaptureOutcome, Cli, CliOutcome, execute_cli};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute_cli(cli) {
        Ok(CliOutcome::Capture(CaptureOutcome::CommittedLocal { task_id, title })) => {
            println!("Captured: {title} ({task_id})");
            ExitCode::SUCCESS
        }
        Ok(CliOutcome::Capture(CaptureOutcome::CommittedRemote { task_id, title })) => {
            println!("Captured (remote): {title} ({task_id})");
            ExitCode::SUCCESS
        }
        Ok(CliOutcome::Capture(CaptureOutcome::HudOpened | CaptureOutcome::MainFocused)) => {
            ExitCode::SUCCESS
        }
        Ok(CliOutcome::Output(text)) => {
            if !text.is_empty() {
                println!("{text}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
