//! Checks the supplementary benchmark without an LLM: the same verifier must
//! reject each original fixture and accept a known implementation.

use std::{fs, path::Path, time::Duration};

use quench_eval::{TaskSet, isolate_project, verify_baseline, verify_task};

const VERIFY_TIMEOUT: Duration = Duration::from_secs(120);

#[tokio::test]
async fn each_supplementary_oracle_rejects_the_baseline_and_accepts_a_reference() {
    let suite = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../evals/extended");
    let cases = [
        (
            "11_atomic_stock_batch",
            "src/stock.rs",
            "late_error_rolls_back_new_and_existing_skus",
            include_str!("fixtures/atomic_stock_reference.rs"),
        ),
        (
            "12_cli_contract",
            "src/main.rs",
            "unreadable_and_invalid_utf8_exit_without_partial_output",
            include_str!("fixtures/line_label_reference.rs"),
        ),
    ];
    let tasks = TaskSet::load(suite)
        .expect("discover supplementary tasks")
        .tasks;
    for (id, source, failure_test, reference) in cases {
        let task = tasks.iter().find(|task| task.spec.id == id).expect(id);
        let baseline = verify_baseline(task, VERIFY_TIMEOUT)
            .await
            .expect("verify baseline");
        assert!(
            !baseline.passed && !baseline.timed_out,
            "{id}: {baseline:?}"
        );
        assert!(
            baseline.command_output.contains(failure_test),
            "{id} did not run its expected hidden test: {baseline:?}"
        );

        let patched = isolate_project(&task.project_dir()).expect("copy project");
        fs::write(patched.path().join(source), reference)
            .expect("install reference in temporary workspace");
        let result = verify_task(task, patched.path(), VERIFY_TIMEOUT).await;
        assert!(result.passed, "{id} rejected its reference: {result:?}");

        assert_ne!(
            fs::read_to_string(task.project_dir().join(source)).unwrap(),
            reference
        );
        assert!(!task.project_dir().join("tests/acceptance.rs").exists());
    }
}
