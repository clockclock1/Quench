# Quench Benchmarks

[English](BENCHMARKS.md) · [简体中文](BENCHMARKS.zh-CN.md)

Reproducible, offline-graded evaluation results for Quench's headless `AgentRuntime` on Linux. None of these figures are official leaderboard scores, and none of them evaluate the GPUI desktop UI or Windows desktop-control engines.

---

## 1. Engineering Regression Suite (7 Tasks × 2 Reps = 28 Trials/Round)

Same model (**DeepSeek Flash**, low reasoning, 1M context), same Docker environment, same prompts and frozen starter files, 180s wall-clock cap per trial, 4-way concurrency, independent offline verifier (with real Chrome verification for frontend tasks).

| Metric | Quench v0.21.9 | Quench v0.21.10 | Quench v0.21.11 | Quench v0.21.12 | Quench v0.21.13-local¹ | Codex CLI 0.180.0² |
|---|---:|---:|---:|---:|---:|---:|
| Valid trials | 14 | 14 | 14 | 14 | **14** | 14 |
| Functionally correct | 14/14 | 13/14 | 14/14 | 12/14 | **14/14** | 14/14 |
| Correct within 180s | 13/14 | 11/14 | 12/14 | 12/14 | **14/14** | 12/14 |
| Frozen raw strict pass | 11/14 | 11/14 | 11/14 | 12/14 | **13/14**³ | 12/14 |
| Timeouts (>180s) | 1 | 2 | 2 | 0 | **0** | 2 |
| Median duration (s) | 50.03 | 60.31 | 73.94 | 45.63 | **52.31** | 122.65 |
| Complete native token trials | 13 | 12 | 12 | 14 | **14** | 13 |

1. Built from local commit `fff5493` right after `v0.21.13`.
2. Latest round run side-by-side against `v0.21.13-local`.
3. Real Chrome verified all 4 frontend submissions (24/24 assertions), turning `13/14` raw simulated-DOM strict into `14/14` real-browser correct and on-time.

**Head-to-head (`v0.21.13-local` vs Codex CLI 0.180.0):**
- **Pairwise outcomes (14 pairs):** Quench **2 wins**, Codex **0 wins**, **12 ties**.
- **Median duration:** Quench `52.31s` vs Codex `122.65s` (**−57.4%**).
- **12 common on-time pairs:** cumulative time `709.47s` vs `1,350.40s` (**−47.5%**); native gross tokens `953,237` vs `2,311,332` (**−58.8%** — native token accounting differs between protocols and is not a billing comparison).

### Per-Task Results (`v0.21.13-local` vs Codex CLI 0.180.0)

| Task | Rep | Quench Result / Time | Codex Result / Time | Quench Tokens | Codex Tokens |
|---|---:|---:|---:|---:|---:|
| Backend concurrent booking | 1 | PASS / 41.15s | PASS / 124.85s | 53,442 | 304,919 |
| Backend concurrent booking | 2 | PASS / 131.43s | PASS / 130.41s | 290,144 | 297,727 |
| Calendar boundary bugfix | 1 | PASS / 79.83s | PASS / 123.27s | 86,453 | 157,006 |
| Calendar boundary bugfix | 2 | PASS / 85.58s | PASS / 94.42s | 116,460 | 167,822 |
| Multi-file config migration | 1 | PASS / 37.77s | PASS / 91.02s | 31,109 | 108,973 |
| Multi-file config migration | 2 | PASS / 30.49s | PASS / 88.67s | 25,473 | 179,045 |
| Ops release & rollback | 1 | PASS / 38.84s | PASS / 145.37s | 45,660 | 351,316 |
| Ops release & rollback | 2 | PASS / 76.12s | FAIL / 182.24s | 111,714 | 358,351 |
| Frontend shopping cart | 1 | PASS³ / 133.71s | FAIL / 180.22s | 174,249 | — |
| Frontend shopping cart | 2 | PASS / 89.84s | PASS / 179.57s | 70,243 | 190,874 |
| Multi-file search & fix | 1 | PASS / 23.25s | PASS / 85.40s | 38,478 | 122,187 |
| Multi-file search & fix | 2 | PASS / 50.96s | PASS / 64.91s | 88,997 | 130,972 |
| Log summary CLI | 1 | PASS / 46.67s | PASS / 122.03s | 56,427 | 200,482 |
| Log summary CLI | 2 | PASS / 53.66s | PASS / 100.48s | 50,351 | 100,009 |

---

## 2. Public Aider Polyglot / Exercism Subset (Partial Run — Blocked by Provider HTTP 403)

> **Status: incomplete (`44/156` settled: `27` valid, `17` invalid due to upstream HTTP 403 / stream interruption, `112` not started).** Valid denominators differ between arms; treat this as diagnostic signal only, not a full benchmark score.

Pinned upstream commit: `7e0611e77b54e2dea774cdc0aa00cf9f7ed6144f` (71 public exercises + 7 engineering tasks, 180s cap, DeepSeek Flash low, 1M context, equal weight per task).

| Group | Quench Correct | Codex Correct | Quench On-Time | Codex On-Time | Quench Median (s) | Codex Median (s) |
|---|---:|---:|---:|---:|---:|---:|
| **All valid** | 9/14 | 6/13 | 9/14 | 5/13 | 84.89 | 130.13 |
| Public exercises | 7/12 | 3/10 | 7/12 | 2/10 | 62.97 | 145.37 |
| — Python | 2/4 | 1/4 | 2/4 | 1/4 | 108.63 | 132.15 |
| — Rust | 3/4 | 2/3 | 3/4 | 1/3 | 60.94 | 180.22 |
| — JavaScript | 2/4 | 0/3 | 2/4 | 0/3 | 78.37 | 145.35 |
| Engineering | 2/2 | 3/3 | 2/2 | 3/3 | 103.64 | 85.43 |

Across the 11 valid paired tasks (including engineering), Quench won 4, Codex won 1, and 6 tied. Common gaps observed on failed public tasks informed later core improvements:
- **Exact API/error contract checks** (e.g., SGF empty-tree message, Go Counting stone vs. out-of-bounds coordinates, Forth empty-stack error text).
- **Fast minimal working implementation** before deep exploration (both arms timed out on Rust `scale_generator` at 180s).
- **Parser malformed-input edge cases** (e.g., Python `dot_dsl`).

---

## 3. Historical Baseline: Quench v0.21.0 vs Pi Coding Agent 1.11.0 (2026-12-25)

Included for transparency showing where Quench started prior to the tool-identity, output-limit recovery, and context-efficiency fixes shipped in `v0.21.1–v0.21.18`.

15 tasks × 2 reps × 2 arms = **60/60 valid trials** (DeepSeek Flash, 8192 output cap, max 20 requests, 1200s cap).

| Metric | Pi 1.11.0 | Quench v0.21.0 |
|---|---:|---:|
| Strict pass | 22/30 (73.33%) | 16/30 (53.33%) |
| Mean normalized score (0–100) | 75.33 | 60.37 |
| Both reps passed | 10/15 | 5/15 |
| Median duration (s) | 42.22 | 54.14 |
| Median tokens / trial | 21,704 | 51,657.5 |
| Total tokens (30 trials) | 1,673,383 | 3,026,280 |

---

## 4. Built-in `quench-eval` Baseline (10 Tasks, 2026-12-11)

Runnable directly from this repository (`cargo run --locked -p quench-eval -- --list`). See [evals/tasks](../evals/tasks) and [evals/extended](../evals/extended).

- Model: `group/free-deepseek-flash`, `max_steps = 20`
- Score: **60.00 / 100** (6/10 PASS)
- First-try `edit_file` success: **100.0%**
- Average steps: **6.10**
- Total tokens: **213,263** (`183,216` prompt / `30,047` completion)

---

## Methodology & Caveats

- All trials ran against isolated candidate workspaces with no access to hidden tests, reference solutions, host files, credentials, or external internet during grading.
- Agent self-reports, exit codes alone, and tool success rates are never counted as pass; an independent verifier inspects the produced files and runs the full test suite.
- **Public-exercise contamination:** Aider Polyglot / Exercism problems may appear in model pretraining data; single-rep deltas do not prove causality.
- **Protocol & token accounting:** Quench and Codex CLI use different native wire formats and output caps (`393,216` vs. Codex's native cap), so gross token counts are indicative rather than exact billing comparisons.
- **Scope:** These benchmarks cover headless coding execution on Linux. Desktop UI responsiveness, GPUI rendering, and Windows background computer-use engines (`Freefall` / `Cua`) are tested separately.
