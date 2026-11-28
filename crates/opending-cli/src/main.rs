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
        Ok(CliOutcome::ImportThings3(outcome)) => {
            let p = &outcome.preview;
            let prefix = if outcome.dry_run {
                "Dry-run preview"
            } else {
                "Things 3 import summary"
            };
            println!(
                "{prefix}: {} areas, {} projects, {} headings, {} tasks, {} checklist items, {} tags ({} skipped)",
                p.areas, p.projects, p.headings, p.tasks, p.checklist_items, p.tags, p.skipped
            );
            for warning in &p.warnings {
                eprintln!("warning: {warning}");
            }
            if let Some(path) = outcome.output_json {
                println!("Wrote portable backup JSON: {}", path.display());
            }
            if let Some(ops) = outcome.committed_ops {
                println!(
                    "Committed {ops} operations to server (latest_seq={})",
                    outcome.latest_seq.unwrap_or(0)
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
