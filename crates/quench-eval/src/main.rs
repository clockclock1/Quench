//! `quench-eval` binary: run graded tasks against a real model and report scores.

use std::process::ExitCode;

use anyhow::{Context, bail};
use quench_core::AgentConfig;
use quench_eval::{
    EvalReport, RunOptions, TaskSet, default_tasks_dir, help_text, parse_args, run_task,
};

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("quench-eval: {err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> anyhow::Result<()> {
    let args = parse_args(std::env::args().skip(1))?;
    if args.help {
        print!("{}", help_text());
        return Ok(());
    }
    init_tracing();

    let tasks_dir = args.tasks_dir.clone().unwrap_or_else(default_tasks_dir);
    let tasks = TaskSet::load(&tasks_dir)?;
    let selected = tasks.filtered(args.filter.as_deref());
    if selected.is_empty() {
        bail!(
            "--filter {} matched no task under {}",
            args.filter.as_deref().unwrap_or(""),
            tasks_dir.display()
        );
    }

    if args.list {
        println!(
            "Loaded {} task(s) from {} (max points: {})",
            tasks.tasks.len(),
            tasks_dir.display(),
            tasks.max_points()
        );
        for task in &selected {
            println!(
                "{:<30} {:<12} {:>3} pts  {}",
                task.spec.id, task.spec.category, task.spec.weight, task.spec.title
            );
        }
        return Ok(());
    }

    let probe = AgentConfig::from_env_in(".");
    probe
        .require_api_key()
        .context("QUENCH_API_KEY must be set to run evaluations")?;
    let model = std::env::var(quench_core::ENV_MODEL)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .unwrap_or_else(|| quench_core::DEFAULT_MODEL.to_string());

    let options = RunOptions {
        max_steps: args.max_steps,
        timeout: args.timeout,
        model: model.clone(),
        ..RunOptions::default()
    };

    println!(
        "Running {} task(s) with model `{model}` (max_steps {}, timeout {}s)\n",
        selected.len(),
        options.max_steps,
        args.timeout.as_secs().max(1)
    );

    let mut outcomes = Vec::with_capacity(selected.len());
    for task in selected {
        println!("▶ {}", task.spec.id);
        let outcome = run_task(task, &options).await?;
        println!(
            "  {} after {:.1}s ({} steps, {} tool calls)\n",
            if outcome.passed { "PASS" } else { "FAIL" },
            outcome.duration_secs,
            outcome.steps,
            outcome.total_tool_calls
        );
        outcomes.push(outcome);
    }

    let report = EvalReport::from_results(model, args.max_steps, outcomes);
    print!("{}", report.render_terminal());
    if let Some(out) = &args.out {
        let (json, markdown) = report.write_outputs(out)?;
        println!("\nwrote {} and {}", json.display(), markdown.display());
    }
    Ok(())
}

fn init_tracing() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .try_init();
}
