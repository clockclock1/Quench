//! Scoring, diagnostics and JSON / Markdown report rendering.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, bail};
use serde::{Deserialize, Serialize};

use crate::runner::TaskRunResult;

/// Aggregated evaluation report for one run.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EvalReport {
    /// Model label.
    pub model: String,
    /// Run timestamp (UTC, `YYYY-MM-DDTHH:MM:SSZ`).
    pub started_at: String,
    /// Step cap used.
    pub max_steps: usize,
    /// Score in `0..=100`.
    pub total_score: f64,
    /// Number of passing tasks.
    pub passed: usize,
    /// Number of evaluated tasks.
    pub total: usize,
    /// `passed / total * 100`.
    pub pass_rate: f64,
    /// Per-task results.
    pub outcomes: Vec<TaskRunResult>,
}

impl EvalReport {
    /// Builds a report, deriving score and pass rate from the outcomes.
    pub fn from_results(
        model: impl Into<String>,
        max_steps: usize,
        outcomes: Vec<TaskRunResult>,
    ) -> Self {
        let max_points: u64 = outcomes
            .iter()
            .map(|outcome| u64::from(outcome.weight))
            .sum();
        let earned: u64 = outcomes
            .iter()
            .map(|outcome| u64::from(outcome.score))
            .sum();
        let total = outcomes.len();
        let passed = outcomes.iter().filter(|outcome| outcome.passed).count();
        let total_score = if max_points == 0 {
            0.0
        } else {
            earned as f64 * 100.0 / max_points as f64
        };
        let pass_rate = if total == 0 {
            0.0
        } else {
            passed as f64 * 100.0 / total as f64
        };
        Self {
            model: model.into(),
            started_at: utc_timestamp(),
            max_steps,
            total_score,
            passed,
            total,
            pass_rate,
            outcomes,
        }
    }

    /// `(successful edit_file calls) / (all edit_file calls)`, `None` when unused.
    pub fn edit_success_rate(&self) -> Option<f64> {
        let calls: usize = self
            .outcomes
            .iter()
            .map(|outcome| outcome.edit_file_calls)
            .sum();
        let failures: usize = self
            .outcomes
            .iter()
            .map(|outcome| outcome.edit_file_failures)
            .sum();
        if calls == 0 {
            None
        } else {
            Some((calls.saturating_sub(failures)) as f64 / calls as f64)
        }
    }

    /// Mean steps across all evaluated tasks.
    pub fn average_steps(&self) -> f64 {
        if self.outcomes.is_empty() {
            return 0.0;
        }
        let steps: u64 = self
            .outcomes
            .iter()
            .map(|outcome| u64::from(outcome.steps))
            .sum();
        steps as f64 / self.outcomes.len() as f64
    }

    /// `(prompt, completion, total)` token sums.
    pub fn token_totals(&self) -> (u64, u64, u64) {
        let prompt: u64 = self
            .outcomes
            .iter()
            .map(|outcome| outcome.prompt_tokens)
            .sum();
        let completion: u64 = self
            .outcomes
            .iter()
            .map(|outcome| outcome.completion_tokens)
            .sum();
        (prompt, completion, prompt + completion)
    }

    /// Failure summaries `(task id, reason)` for tasks that did not pass.
    pub fn failure_summaries(&self) -> Vec<(String, String)> {
        self.outcomes
            .iter()
            .filter(|outcome| !outcome.passed)
            .map(|outcome| {
                (
                    outcome.id.clone(),
                    outcome
                        .failure_reason
                        .clone()
                        .unwrap_or_else(|| "unknown failure".to_string()),
                )
            })
            .collect()
    }

    /// Human readable terminal rendering.
    pub fn render_terminal(&self) -> String {
        let mut out = String::new();
        out.push_str("Quench Eval\n");
        out.push_str(&format!("  model          : {}\n", self.model));
        out.push_str(&format!("  time           : {}\n", self.started_at));
        out.push_str(&format!("  max_steps      : {}\n", self.max_steps));
        out.push_str(&format!(
            "  score          : {:.2} / 100\n",
            self.total_score
        ));
        out.push_str(&format!(
            "  pass rate      : {:.2}% ({}/{})\n",
            self.pass_rate, self.passed, self.total
        ));
        out.push_str(&format!(
            "  edit_file      : {}\n",
            format_rate(self.edit_success_rate())
        ));
        out.push_str(&format!("  avg steps      : {:.1}\n", self.average_steps()));
        let (prompt, completion, total) = self.token_totals();
        out.push_str(&format!(
            "  tokens         : prompt {prompt} / completion {completion} / total {total}\n"
        ));
        out.push('\n');
        for outcome in &self.outcomes {
            out.push_str(&format!(
                "  {:<28} {:<10} {}  {:>6.2}s  steps {:>2}{}  tools {:>2}  edit {}/{}  tok {}/{}\n",
                outcome.id,
                outcome.category,
                if outcome.passed { "PASS" } else { "FAIL" },
                outcome.duration_secs,
                outcome.steps,
                if outcome.hit_max_steps { " (max)" } else { "" },
                outcome.total_tool_calls,
                outcome.edit_file_failures,
                outcome.edit_file_calls,
                outcome.prompt_tokens,
                outcome.completion_tokens,
            ));
        }
        let failures = self.failure_summaries();
        if !failures.is_empty() {
            out.push_str("\n  failures:\n");
            for (id, reason) in failures {
                out.push_str(&format!("    - {id}: {reason}\n"));
            }
        }
        out
    }

    /// Full Markdown scorecard.
    pub fn render_markdown(&self) -> String {
        let mut out = String::new();
        out.push_str("# Quench Eval Report\n\n");
        out.push_str("## 总览\n\n");
        out.push_str(&format!("- 模型: `{}`\n", self.model));
        out.push_str(&format!("- 时间: {}\n", self.started_at));
        out.push_str(&format!("- max_steps: {}\n", self.max_steps));
        out.push_str(&format!("- 总分: **{:.2} / 100**\n", self.total_score));
        out.push_str(&format!(
            "- 通过率: **{:.2}%** ({}/{})\n\n",
            self.pass_rate, self.passed, self.total
        ));

        out.push_str("## 每题明细\n\n");
        out.push_str(
            "| 题目 | 类别 | 结果 | 耗时(s) | 步数 | 工具调用 | edit_file 失败 | prompt | completion |\n",
        );
        out.push_str("|---|---|---|---:|---:|---:|---:|---:|---:|\n");
        for outcome in &self.outcomes {
            out.push_str(&format!(
                "| {} | {} | {} | {:.2} | {}{} | {} | {}/{} | {} | {} |\n",
                outcome.id,
                outcome.category,
                if outcome.passed { "PASS" } else { "FAIL" },
                outcome.duration_secs,
                outcome.steps,
                if outcome.hit_max_steps {
                    " (max_steps)"
                } else {
                    ""
                },
                outcome.total_tool_calls,
                outcome.edit_file_failures,
                outcome.edit_file_calls,
                outcome.prompt_tokens,
                outcome.completion_tokens,
            ));
        }

        let (prompt, completion, total) = self.token_totals();
        out.push_str("\n## 汇总诊断\n\n");
        out.push_str(&format!(
            "- edit_file 一次成功率: {}\n",
            format_rate(self.edit_success_rate())
        ));
        out.push_str(&format!("- 平均解题步数: {:.2}\n", self.average_steps()));
        out.push_str(&format!(
            "- Token 消耗: prompt {prompt} / completion {completion} / total {total}\n"
        ));

        let failures = self.failure_summaries();
        if failures.is_empty() {
            out.push_str("\n## 失败根因\n\n无。\n");
        } else {
            out.push_str("\n## 失败根因\n\n");
            for (id, reason) in failures {
                out.push_str(&format!("- `{id}`: {reason}\n"));
            }
        }
        out
    }

    /// Writes the JSON and Markdown pair selected by `out`.
    ///
    /// * `*.json` -> same base `*.md`
    /// * `*.md` -> same base `*.json`
    /// * existing directory -> `report.json` / `report.md`
    /// * anything else -> `<out>.json` / `<out>.md`
    pub fn write_outputs(&self, out: &Path) -> anyhow::Result<(PathBuf, PathBuf)> {
        let (json_path, markdown_path) = output_paths(out);
        if let Some(parent) = json_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating output directory {}", parent.display()))?;
        }
        let json = serde_json::to_string_pretty(self).context("serializing report JSON")?;
        fs::write(&json_path, json).with_context(|| format!("writing {}", json_path.display()))?;
        fs::write(&markdown_path, self.render_markdown())
            .with_context(|| format!("writing {}", markdown_path.display()))?;
        Ok((json_path, markdown_path))
    }
}

/// Resolves the JSON/Markdown output pair for a `--out` argument.
pub fn output_paths(out: &Path) -> (PathBuf, PathBuf) {
    let extension = out
        .extension()
        .and_then(|value| value.to_str())
        .map(|value| value.to_ascii_lowercase());
    match extension.as_deref() {
        Some("json") => (out.to_path_buf(), out.with_extension("md")),
        Some("md") => (out.with_extension("json"), out.to_path_buf()),
        _ if out.is_dir() => (out.join("report.json"), out.join("report.md")),
        _ => {
            let json = PathBuf::from(format!("{}.json", out.display()));
            let markdown = PathBuf::from(format!("{}.md", out.display()));
            (json, markdown)
        }
    }
}

/// Formats an optional rate as a percentage or `N/A`.
pub fn format_rate(rate: Option<f64>) -> String {
    match rate {
        Some(value) => format!("{:.1}%", value * 100.0),
        None => "N/A".to_string(),
    }
}

/// Current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn utc_timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    format_iso8601(seconds)
}

fn format_iso8601(epoch_seconds: u64) -> String {
    let days = (epoch_seconds / 86_400) as i64;
    let seconds_of_day = epoch_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        seconds_of_day / 3600,
        (seconds_of_day % 3600) / 60,
        seconds_of_day % 60
    )
}

// Howard Hinnant's civil_from_days algorithm (proleptic Gregorian calendar).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let mp = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year, month as u32, day as u32)
}

/// Validates that a score stays inside the contract range.
pub fn validate_score(score: f64) -> anyhow::Result<()> {
    if !(0.0..=100.0).contains(&score) {
        bail!("score {score} is outside 0..=100");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_timestamp_epoch() {
        assert_eq!(format_iso8601(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_iso8601(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn output_paths_extension_rules() {
        let (json, md) = output_paths(Path::new("out/score.json"));
        assert_eq!(json, PathBuf::from("out/score.json"));
        assert_eq!(md, PathBuf::from("out/score.md"));

        let (json, md) = output_paths(Path::new("out/score.md"));
        assert_eq!(json, PathBuf::from("out/score.json"));
        assert_eq!(md, PathBuf::from("out/score.md"));

        let (json, md) = output_paths(Path::new("out/prefix"));
        assert_eq!(json, PathBuf::from("out/prefix.json"));
        assert_eq!(md, PathBuf::from("out/prefix.md"));
    }
}
