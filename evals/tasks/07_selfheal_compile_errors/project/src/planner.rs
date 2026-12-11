//! Planning helpers built on top of the task graph.

use crate::graph::Task;

/// Failure modes when ordering tasks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlanError {
    /// The graph contains a cycle or references an unknown task.
    Cycle,
}

/// Orders `tasks` so that every task comes after its dependencies.
///
/// Repeatedly appends the first task in input order whose dependencies are already
/// planned. Unknown dependencies and cycles both yield [`PlanError::Cycle`].
pub fn plan(tasks: &[Task]) -> Result<Vec<String>, PlanError> {
    let mut pending: Vec<Task> = tasks.to_vec();
    let mut planned: Vec<String> = Vec::new();
    while !pending.is_empty() {
        for task in pending.iter_mut() {
            task.prune(&planned);
        }
        let ready = pending.iter().position(|task| task.deps.is_empty());
        let Some(position) = ready else {
            return Err(PlanError::Cycle);
        };
        let task = pending.remove(position);
        if planned.contains(&task.id) {
            continue;
        }
        planned.push(task.id);
    }
    Ok(planned)
}

/// First dependency of `task`, or `"none"` when it has none.
pub fn first_dep(task: &Task) -> &str {
    let fallback = String::from("none");
    task.deps
        .first()
        .map(String::as_str)
        .unwrap_or(fallback.as_str())
}

/// Joins ids with commas.
fn join_ids<T: std::fmt::Debug>(items: &[T]) -> String {
    items
        .iter()
        .map(|item| item.to_string())
        .collect::<Vec<_>>()
        .join(",")
}

/// Comma separated summary of the task ids.
pub fn summary(tasks: &[Task]) -> String {
    let ids: Vec<String> = tasks.iter().map(|task| task.id.clone()).collect();
    join_ids(&ids)
}
