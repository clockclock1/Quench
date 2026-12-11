use eval_task_08::{Job, ScheduleError, schedule};

#[test]
fn hidden_priority_wins_among_ready_jobs() {
    let jobs = vec![
        Job::new("c", 2, &[]),
        Job::new("b", 7, &[]),
        Job::new("a", 5, &[]),
    ];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["b".to_string(), "a".to_string(), "c".to_string()]
    );
}

#[test]
fn hidden_dependencies_override_priority() {
    let jobs = vec![Job::new("fast", 9, &["slow"]), Job::new("slow", 1, &[])];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["slow".to_string(), "fast".to_string()]
    );
}

#[test]
fn hidden_rejects_cycles_self_dependencies_and_unknown_dependencies() {
    assert_eq!(
        schedule(&[Job::new("a", 1, &["b"]), Job::new("b", 1, &["a"])]),
        Err(ScheduleError::Cycle)
    );
    assert_eq!(schedule(&[Job::new("a", 1, &["a"])]), Err(ScheduleError::Cycle));
    assert_eq!(schedule(&[Job::new("a", 1, &["ghost"])]), Err(ScheduleError::Cycle));
}

#[test]
fn hidden_empty_graph_is_ok() {
    assert_eq!(schedule(&[]), Ok(Vec::new()));
}

#[test]
fn hidden_diamond_respects_order_and_priority() {
    let jobs = vec![
        Job::new("release", 9, &["test", "build"]),
        Job::new("test", 3, &["build"]),
        Job::new("build", 5, &[]),
    ];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["build".to_string(), "test".to_string(), "release".to_string()]
    );
}

#[test]
fn hidden_three_chain() {
    let jobs = vec![
        Job::new("a", 1, &[]),
        Job::new("b", 1, &["a"]),
        Job::new("c", 1, &["b"]),
    ];
    assert_eq!(
        schedule(&jobs).expect("schedules"),
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
}
