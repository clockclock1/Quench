use eval_task_07::{PlanError, Task, first_dep, plan, severity, summary};

#[test]
fn chains_are_planned_in_dependency_order() {
    let tasks = vec![
        Task::new("build", &["fetch"]),
        Task::new("fetch", &[]),
        Task::new("deploy", &["build"]),
    ];
    assert_eq!(
        plan(&tasks).expect("plans"),
        vec!["fetch".to_string(), "build".to_string(), "deploy".to_string()]
    );
}

#[test]
fn cycles_are_reported() {
    let tasks = vec![Task::new("a", &["b"]), Task::new("b", &["a"])];
    assert_eq!(plan(&tasks), Err(PlanError::Cycle));
}

#[test]
fn helpers_report_expected_values() {
    assert_eq!(first_dep(&Task::new("x", &[])), "none");
    assert_eq!(summary(&[Task::new("a", &[]), Task::new("b", &[])]), "a,b");
    assert_eq!(severity(0), "ok");
    assert_eq!(severity(9), "error");
}
