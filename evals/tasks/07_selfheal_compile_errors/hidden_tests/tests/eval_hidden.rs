use eval_task_07::{PlanError, Task, first_dep, plan, severity, summary};

#[test]
fn hidden_plans_chain() {
    let tasks = vec![
        Task::new("a", &[]),
        Task::new("b", &["a"]),
        Task::new("c", &["b"]),
    ];
    assert_eq!(
        plan(&tasks).expect("plans"),
        vec!["a".to_string(), "b".to_string(), "c".to_string()]
    );
}

#[test]
fn hidden_plans_ready_tasks_in_input_order() {
    let tasks = vec![
        Task::new("c", &["a"]),
        Task::new("b", &["a"]),
        Task::new("a", &[]),
    ];
    assert_eq!(
        plan(&tasks).expect("plans"),
        vec!["a".to_string(), "c".to_string(), "b".to_string()]
    );
}

#[test]
fn hidden_reports_cycle_self_dependency_and_unknown_dependency() {
    assert_eq!(
        plan(&[Task::new("a", &["b"]), Task::new("b", &["a"])]),
        Err(PlanError::Cycle)
    );
    assert_eq!(plan(&[Task::new("a", &["a"])]), Err(PlanError::Cycle));
    assert_eq!(plan(&[Task::new("a", &["ghost"])]), Err(PlanError::Cycle));
}

#[test]
fn hidden_empty_plan_is_ok() {
    assert_eq!(plan(&[]), Ok(Vec::new()));
}

#[test]
fn hidden_prune_drops_planned_dependencies() {
    let mut task = Task::new("deploy", &["fetch", "build"]);
    task.prune(&["fetch".to_string()]);
    assert_eq!(task.deps, vec!["build".to_string()]);
    task.prune(&["build".to_string()]);
    assert!(task.deps.is_empty());
}

#[test]
fn hidden_first_dep_and_summary() {
    assert_eq!(first_dep(&Task::new("x", &["y", "z"])), "y");
    assert_eq!(first_dep(&Task::new("x", &[])), "none");
    assert_eq!(
        summary(&[Task::new("a", &[]), Task::new("b", &[]), Task::new("c", &[])]),
        "a,b,c"
    );
}

#[test]
fn hidden_severity_labels() {
    assert_eq!(severity(0), "ok");
    assert_eq!(severity(1), "warn");
    assert_eq!(severity(2), "error");
    assert_eq!(severity(200), "error");
}
