use std::process::ExitCode;

use clap::Parser;
use opending_cli::{CaptureOutcome, Cli, execute_with_outcome};

fn main() -> ExitCode {
    let cli = Cli::parse();
    match execute_with_outcome(cli) {
        Ok(CaptureOutcome::CommittedLocal { task_id, title }) => {
            println!("Captured: {title} ({task_id})");
            ExitCode::SUCCESS
        }
        Ok(CaptureOutcome::CommittedRemote { task_id, title }) => {
            println!("Captured (remote): {title} ({task_id})");
            ExitCode::SUCCESS
        }
        Ok(CaptureOutcome::HudOpened | CaptureOutcome::MainFocused) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
