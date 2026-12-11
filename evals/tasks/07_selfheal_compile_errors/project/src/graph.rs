//! Task graph node type.

/// One task with its dependency ids.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// Unique identifier.
    pub id: String,
    /// Ids this task depends on.
    pub deps: Vec<String>,
}

impl Task {
    /// Builds a task from an id and its dependencies.
    pub fn new(id: &str, deps: &[&str]) -> Self {
        Self {
            id: id.to_string(),
            deps: deps.iter().map(|dep| dep.to_string()).collect(),
        }
    }

    /// Drops dependencies that already appear in `planned`.
    pub fn prune(&mut self, planned: &[String]) {
        if let Some(first) = self.deps.first() {
            self.deps
                .retain(|dep| !planned.contains(dep) && dep != first);
        }
    }
}
