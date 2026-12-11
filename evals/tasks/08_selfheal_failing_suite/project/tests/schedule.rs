use eval_task_08::{Job, ScheduleError, schedule};

#[test]
fn higher_priority_ready_jobs_run_first() {
    let jobs = vec![Job::new("low", 1, &[]), Job::new("high", 9, &[])];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["high".to_string(), "low".to_string()]
    );
}

#[test]
fn cycles_are_rejected() {
    let jobs = vec![Job::new("a", 1, &["b"]), Job::new("b", 1, &["a"])];
    assert_eq!(schedule(&jobs), Err(ScheduleError::Cycle));
}

#[test]
fn dependencies_run_before_dependents_in_chains() {
    let jobs = vec![
        Job::new("deploy", 9, &["build"]),
        Job::new("build", 5, &["gen"]),
        Job::new("gen", 1, &[]),
    ];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["gen".to_string(), "build".to_string(), "deploy".to_string()]
    );
}

#[test]
fn equal_priority_keeps_input_order() {
    let jobs = vec![Job::new("a", 5, &[]), Job::new("b", 5, &[])];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["a".to_string(), "b".to_string()]
    );
}
