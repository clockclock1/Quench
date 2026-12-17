# Supplementary Quench agent evaluations

The original ten tasks under `evals/tasks` are unchanged. Run this opt-in suite as a separate
benchmark so its scores are not compared directly with historical reports.

| Task | What it exercises | Hidden acceptance |
| --- | --- | --- |
| `11_atomic_stock_batch` | A compiling library with ordered updates requiring rollback | Failed late updates leave every entry and key untouched, checked overflow/underflow and first error index, repeated SKU order, and known-vs-unknown zero semantics |
| `12_cli_contract` | A real binary's input and error-handling contract | Exact stdout, stderr and process exit status; Unicode paths/text; mixed line endings; missing/extra arguments; unreadable or non-UTF-8 input without partial output |

Both fixtures use only Rust's standard library; the hidden acceptance command runs offline.
The harness supplies only the task prompt and an isolated copy of `project/` to the coding
agent; do not open the task's parent directory as the agent's workspace, because it contains its
hidden acceptance tests. For a Desktop run, copy `project/` outside the task directory and send
the contents of `prompt.txt` to that copied project. Only after the agent has finished should an
evaluator copy in `hidden_tests/` and run `cargo test --offline`.

With a configured model, use:

```text
cargo run -p quench-eval -- --tasks-dir evals/extended --list
cargo run -p quench-eval -- --tasks-dir evals/extended --out evals/results/extended
```

No model, credentials, or network access are needed to verify the quality of the oracles:

```text
cargo test -p quench-eval --offline --test extended_tasks
```

The oracle test exercises the real verifier on isolated copies: each starter must fail a known
hidden test, and a checked-in reference (kept outside the task directories) must pass every test.
This is not a measure of the model's solving ability.
