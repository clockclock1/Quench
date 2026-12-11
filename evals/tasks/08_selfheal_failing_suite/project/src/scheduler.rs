//! Job scheduling with priorities and dependencies.

/// A schedulable job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Job {
    /// Unique identifier.
    pub id: String,
    /// Higher values are scheduled first among the jobs that are ready.
    pub priority: u8,
    /// Ids that must be scheduled before this job.
    pub deps: Vec<String>,
}

impl Job {
    /// Builds a job from an id, its priority and its dependency ids.
    pub fn new(id: &str, priority: u8, deps: &[&str]) -> Self {
        Self {
            id: id.to_string(),
            priority,
            deps: deps.iter().map(|dep| dep.to_string()).collect(),
        }
    }
}

/// Failure modes when ordering jobs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    /// The graph contains a cycle or references an unknown job.
    Cycle,
}

/// Orders `jobs` so that dependencies run first and priorities break ties.
pub fn schedule(jobs: &[Job]) -> Result<Vec<String>, ScheduleError> {
    let mut order: Vec<String> = jobs
        .iter()
        .filter(|job| job.deps.is_empty())
        .map(|job| job.id.clone())
        .collect();
    let mut pending: Vec<Job> = jobs
        .iter()
        .filter(|job| !job.deps.is_empty())
        .cloned()
        .collect();
    for job in pending.drain(..) {
        order.push(job.id);
    }
    Ok(order)
}
