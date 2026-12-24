//! Command line parsing for the `quench-eval` binary.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};

/// Default per-task agent budget in seconds.
pub const DEFAULT_TIMEOUT_SECS: u64 = 180;

/// Parsed command line options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    /// Case-insensitive substring filter over task id and category.
    pub filter: Option<String>,
    /// Step cap override.
    pub max_steps: usize,
    /// Optional report output path.
    pub out: Option<PathBuf>,
    /// Per-task wall-clock budget.
    pub timeout: Duration,
    /// Custom task directory.
    pub tasks_dir: Option<PathBuf>,
    /// Only list loaded tasks.
    pub list: bool,
    /// Print help and exit.
    pub help: bool,
}

impl Default for CliArgs {
    fn default() -> Self {
        Self {
            filter: None,
            max_steps: quench_core::DEFAULT_MAX_STEPS,
            out: None,
            timeout: Duration::from_secs(DEFAULT_TIMEOUT_SECS),
            tasks_dir: None,
            list: false,
            help: false,
        }
    }
}

/// Parses arguments (without the program name).
pub fn parse_args<I>(args: I) -> anyhow::Result<CliArgs>
where
    I: IntoIterator<Item = String>,
{
    let mut parsed = CliArgs::default();
    let mut args = args.into_iter();
    while let Some(raw) = args.next() {
        let (flag, inline) = match raw.split_once('=') {
            Some((flag, value)) => (flag.to_string(), Some(value.to_string())),
            None => (raw.clone(), None),
        };
        match flag.as_str() {
            "--help" | "-h" => parsed.help = true,
            "--list" => parsed.list = true,
            "--filter" => {
                let value = take_value("--filter", inline, &mut args)?;
                parsed.filter = Some(value);
            }
            "--max-steps" => {
                let value = take_value("--max-steps", inline, &mut args)?;
                let steps: usize = value.parse().with_context(|| {
                    format!("--max-steps expects a positive integer, got `{value}`")
                })?;
                if steps < 1 {
                    bail!("--max-steps must be at least 1");
                }
                parsed.max_steps = steps;
            }
            "--out" => {
                let value = take_value("--out", inline, &mut args)?;
                parsed.out = Some(PathBuf::from(value));
            }
            "--timeout" => {
                let value = take_value("--timeout", inline, &mut args)?;
                let seconds: u64 = value.parse().with_context(|| {
                    format!("--timeout expects a positive integer, got `{value}`")
                })?;
                if seconds < 1 {
                    bail!("--timeout must be at least 1 second");
                }
                parsed.timeout = Duration::from_secs(seconds);
            }
            "--tasks-dir" => {
                let value = take_value("--tasks-dir", inline, &mut args)?;
                parsed.tasks_dir = Some(PathBuf::from(value));
            }
            other if other.starts_with("--") => {
                bail!("unknown option `{other}` (run --help for usage)")
            }
            other => bail!("unexpected positional argument `{other}` (run --help for usage)"),
        }
    }
    Ok(parsed)
}

fn take_value<I>(flag: &str, inline: Option<String>, args: &mut I) -> anyhow::Result<String>
where
    I: Iterator<Item = String>,
{
    if let Some(value) = inline {
        if value.is_empty() {
            bail!("{flag} requires a value");
        }
        return Ok(value);
    }
    match args.next() {
        Some(value) if !value.is_empty() => Ok(value),
        _ => bail!("{flag} requires a value"),
    }
}

/// Usage text for `--help`.
pub fn help_text() -> String {
    format!(
        "quench-eval — headless end-to-end evaluation harness for Quench\n\
         \n\
         Usage: quench-eval [OPTIONS]\n\
         \n\
         Options:\n\
         \x20 --filter <name>     Only run tasks whose id or category contains <name>\n\
         \x20 --max-steps <n>     Step cap per task (default {}, minimum 1)\n\
         \x20 --out <path>        Write JSON + Markdown report (path rules: *.json -> *.md,\n\
         \x20                     *.md -> *.json, directory -> report.json/report.md,\n\
         \x20                     otherwise <path>.json and <path>.md)\n\
         \x20 --timeout <secs>    Per-task wall-clock budget (default {})\n\
         \x20 --tasks-dir <path>  Directory holding the task folders (default evals/tasks)\n\
         \x20 --list              List loaded tasks without calling the API\n\
         \x20 --help              Show this help\n\
         \n\
         Environment:\n\
         \x20 QUENCH_API_BASE, QUENCH_API_KEY, QUENCH_MODEL\n\
         \x20 QUENCH_EVAL_ACP=on|off (optional; unset uses native default)\n\
         \x20 QUENCH_EVAL_THINKING_LEVEL=off|minimal|low|medium|high|xhigh|max\n\
         \x20   Optional requested effort; provider compatibility is not guaranteed.\n\
         \x20   On generic gateways, off may omit the effort field, not disable thinking.\n\
         \x20 QUENCH_EVAL_MAX_OUTPUT_TOKENS=<positive integer> (optional ceiling)\n\
         \x20   At most 16000000; never raises a lower request/model/context ceiling.\n\
         \x20   Unset keeps the existing output policy; server enforcement may vary.\n\
         \x20 QUENCH_EVAL_DYNAMIC_OUTPUT_CAP=<base+1..16384> (optional, default off)\n\
         \x20   Requires explicit base cap. At most one higher request per parent turn\n\
         \x20   after an explicit output-limit interruption; no higher retries.\n\
         \x20 QUENCH_EVAL_ACTION_NUDGE=on|off (experimental, default off)\n\
         \x20   Conditional advisory after substantial paired read-only evidence; grants no authority.\n",
        quench_core::DEFAULT_MAX_STEPS,
        DEFAULT_TIMEOUT_SECS
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(values: &[&str]) -> anyhow::Result<CliArgs> {
        parse_args(values.iter().map(|value| value.to_string()))
    }

    #[test]
    fn defaults_are_contract_values() {
        let parsed = args(&[]).expect("parses");
        assert_eq!(parsed.max_steps, quench_core::DEFAULT_MAX_STEPS);
        assert_eq!(parsed.timeout, Duration::from_secs(180));
        assert!(parsed.filter.is_none());
        assert!(!parsed.list);
    }

    #[test]
    fn parses_every_documented_flag() {
        let parsed = args(&[
            "--filter",
            "bugfix",
            "--max-steps",
            "7",
            "--out",
            "reports/run",
            "--timeout",
            "42",
            "--tasks-dir",
            "tasks",
            "--list",
        ])
        .expect("parses");
        assert_eq!(parsed.filter.as_deref(), Some("bugfix"));
        assert_eq!(parsed.max_steps, 7);
        assert_eq!(parsed.out, Some(PathBuf::from("reports/run")));
        assert_eq!(parsed.timeout, Duration::from_secs(42));
        assert_eq!(parsed.tasks_dir, Some(PathBuf::from("tasks")));
        assert!(parsed.list);
    }

    #[test]
    fn accepts_inline_values() {
        let parsed = args(&["--max-steps=3", "--filter=refactor"]).expect("parses");
        assert_eq!(parsed.max_steps, 3);
        assert_eq!(parsed.filter.as_deref(), Some("refactor"));
    }

    #[test]
    fn rejects_invalid_input() {
        assert!(args(&["--max-steps", "0"]).is_err());
        assert!(args(&["--timeout", "0"]).is_err());
        assert!(args(&["--max-steps"]).is_err());
        assert!(args(&["--bogus"]).is_err());
        assert!(args(&["stray"]).is_err());
    }

    #[test]
    fn help_lists_all_flags() {
        let help = help_text();
        for flag in [
            "--filter",
            "--max-steps",
            "--out",
            "--timeout",
            "--tasks-dir",
            "--list",
            "--help",
        ] {
            assert!(help.contains(flag), "help is missing {flag}");
        }
    }
}
