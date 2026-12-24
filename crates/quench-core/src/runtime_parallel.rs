//! Ordered, bounded overlap for trusted side-effect-free workspace reads.
//! Complex tools always use the regular two-phase approval/execution path.
use super::*;
use futures_util::{StreamExt, stream};

const STANDARD_READS: usize = 4;
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum ReadLane {
    Ordinary,
    LocalFile,
}
impl ReadLane {
    pub(super) fn for_tool(tool: Option<Arc<dyn quench_tools::Tool>>) -> Self {
        use std::any::TypeId;
        if tool.is_some_and(|t| {
            t.as_ref().type_id() == TypeId::of::<quench_tools::builtin::ReadFileTool>()
        }) {
            Self::LocalFile
        } else {
            Self::Ordinary
        }
    }
    fn width(self) -> usize {
        match self {
            Self::Ordinary => STANDARD_READS,
            Self::LocalFile => quench_tools::builtin::local_file_read_parallelism(),
        }
    }
    pub(super) fn window(self) -> usize {
        if self == Self::LocalFile {
            self.width() * 2
        } else {
            self.width()
        }
    }
}

// Local readers may finish in any order. Refill a free slot immediately, even if
// the earliest file is slow. The caller bounds this window to twice its lane width.
fn ordered_reads<F: std::future::Future>(
    reads: Vec<F>,
    lane: ReadLane,
) -> impl futures_util::Stream<Item = F::Output> {
    debug_assert!(reads.len() <= lane.window());
    let iter = stream::iter(reads);
    let width = lane.width();
    if lane == ReadLane::Ordinary {
        return iter.buffered(width).left_stream();
    }
    let completions = iter
        .enumerate()
        .map(|(i, f)| async move { (i, f.await) })
        .buffer_unordered(width);
    stream::unfold(
        (
            Box::pin(completions),
            std::collections::BTreeMap::new(),
            0usize,
        ),
        |(mut active, mut stash, next)| async move {
            loop {
                if let Some(value) = stash.remove(&next) {
                    return Some((value, (active, stash, next + 1)));
                }
                let (i, value) = active.next().await?;
                stash.insert(i, value);
            }
        },
    )
    .right_stream()
}

impl TurnRunner {
    pub(super) fn read_lane(&self, call: &ToolCall) -> ReadLane {
        if call.name == "read_file" {
            ReadLane::for_tool(self.tools.get(&call.name))
        } else {
            ReadLane::Ordinary
        }
    }
    pub(super) fn is_parallel_read(&self, call: &ToolCall) -> bool {
        call.name != crate::tool_budget::ACTIVATE_TOOLS_NAME
            && !crate::acp::is_acp_tool_name(&call.name)
            && ((crate::network_tools::is_web(&call.name)
                && (call.name != "web_search"
                    || matches!(
                        self.config.web_search_backend,
                        crate::WebSearchBackend::DuckDuckGo
                            | crate::WebSearchBackend::Searxng { .. }
                    )))
                || self
                    .tools
                    .get(&call.name)
                    .is_some_and(|t| t.parallel_read() && !t.needs_cancel_cleanup()))
    }

    /// None retains the ordinary per-call approval path; Some(true) narrows
    /// the literal documentation fetch to zero redirects. Shared with serial dispatch.
    pub(super) fn covered_web_read(
        &self,
        name: &str,
        input: &serde_json::Value,
        detail: &serde_json::Value,
        explicit: bool,
    ) -> Option<bool> {
        // Full-auto (`PermissionMode::Auto`) is an explicit, session-wide grant: every web
        // read is covered without topic/URL scoping or any approval prompt.
        let policy = self.permission_config.borrow();
        if explicit || policy.permission_mode == PermissionMode::Auto {
            return Some(false);
        }
        self.web_request_scope
            .as_ref()
            .filter(|scope| scope.permits(&policy, name, input, detail))
            .map(|_| name == "web_fetch")
    }

    /// Recovery may only reuse an already authorized native public search. Neither an
    /// "always allow" grant, extension metadata, a paid backend, nor a mixed batch
    /// substitutes for the user's direct topic. Preparation performs no network I/O.
    pub(super) async fn regenerated_public_searches_are_covered(
        &self,
        policy: &AgentConfig,
        calls: &[ToolCall],
        workspace: &WorkspaceRoot,
    ) -> bool {
        if policy.permission_mode == PermissionMode::Auto {
            return !self.cancel.is_cancelled();
        }
        let Some(scope) = self.web_request_scope.as_ref() else {
            return false;
        };
        if self.cancel.is_cancelled() || !(1..=3).contains(&calls.len()) {
            return false;
        }
        for call in calls {
            if call.name != "web_search" {
                return false;
            }
            let Ok(tool) = self.authorized_tool(call) else {
                return false;
            };
            let ctx = ToolContext {
                call_id: call.id.clone(),
                workspace: workspace.clone(),
                cancel: self.cancel.clone(),
                output_tx: None,
            };
            let input = call.arguments_value();
            let Ok(ToolPreparation::NeedsExecutionApproval { detail, .. }) =
                tool.prepare(&input, &ctx).await
            else {
                return false;
            };
            if !scope.permits(policy, &call.name, &input, &detail) {
                return false;
            }
        }
        !self.cancel.is_cancelled()
    }

    async fn preapprove_web(&self, call: &ToolCall, ctx: &ToolContext) -> Option<ToolPreparation> {
        let tool = self.authorized_tool(call).ok()?;
        let input = call.arguments_value();
        let mut prep = tool.prepare(&input, ctx).await.ok()?;
        let key = crate::network_tools::grant_key(&call.name, &input, &self.config, &prep);
        let ToolPreparation::NeedsExecutionApproval { detail, .. } = &mut prep else {
            return None;
        };
        let explicit = self.config.tool_permission(&call.name) == ToolPermission::Allow
            || self
                .session_approvals
                .lock()
                .is_ok_and(|grants| grants.contains(&key));
        if self.covered_web_read(&call.name, &input, detail, explicit)? {
            detail["max_redirects"] = serde_json::json!(0);
        }
        Some(prep)
    }

    pub(super) async fn parallel_reads(
        &mut self,
        calls: Vec<ToolCall>,
        workspace: &WorkspaceRoot,
        lazy: &mut crate::tool_budget::LazyToolSelector,
    ) -> bool {
        if self.cancel.is_cancelled() {
            return false;
        }
        let mut ready = Vec::with_capacity(calls.len());
        for call in calls {
            let ctx = ToolContext {
                call_id: call.id.clone(),
                workspace: workspace.clone(),
                cancel: self.cancel.clone(),
                output_tx: None,
            };
            let prepared = if crate::network_tools::is_web(&call.name) {
                if let Some(p) = self.preapprove_web(&call, &ctx).await {
                    Some(p)
                } else {
                    // Flush earlier admitted operations *before* requesting input. No
                    // outbound traffic occurs during the canonical web preflight.
                    if !self.run_read_group(std::mem::take(&mut ready)).await
                        || self.cancel.is_cancelled()
                    {
                        return false;
                    }
                    self.begin_call(&call);
                    lazy.mark_active(&call.name);
                    let outcome = self.invoke_tool(&call, workspace).await;
                    self.checkpoint_metrics();
                    match outcome {
                        ToolOutcome::Cancelled => return false,
                        ToolOutcome::Output(out) => self.finish_call(&call, out).await,
                    }
                    continue;
                }
            } else {
                None
            };
            lazy.mark_active(&call.name);
            ready.push((call, ctx, prepared));
        }
        self.run_read_group(ready).await
    }

    async fn run_read_group(
        &mut self,
        group: Vec<(ToolCall, ToolContext, Option<ToolPreparation>)>,
    ) -> bool {
        if group.is_empty() {
            return true;
        }
        if self.cancel.is_cancelled() {
            return false;
        }
        // Lane identity is based on the concrete implementation, never its advertised name.
        let lane = self.read_lane(&group[0].0);
        let mut reads = Vec::with_capacity(group.len());
        for (call, ctx, web_prep) in group {
            self.begin_call(&call);
            let checked = self.authorized_tool(&call);
            reads.push(async move {
                let mut duration = None;
                let task = async {
                    let tool = match checked {
                        Ok(tool) => tool, Err(output) => return Ok(output),
                    };
                    let input = call.arguments_value();
                    let prep = if let Some(preapproved) = web_prep {
                        preapproved
                    } else {
                        let prepared = tool.prepare(&input, &ctx).await?;
                        // Even a misclassified extension cannot run a staged write or
                        // approval-bearing request as a plain local read.
                        if !matches!(prepared, ToolPreparation::Ready) {
                            return Err(ToolError::Execution(
                                "This tool requested approval as an independent read; it was not executed.".into()
                            ));
                        }
                        prepared
                    };
                    let start = Instant::now();
                    let output = tool.execute(input, prep, &ctx).await;
                    duration = Some(elapsed_us(start));
                    output
                };
                let result = tokio::select! {
                    biased;
                    _ = ctx.cancel.cancelled() => Err(ToolError::Cancelled),
                    result = task => result,
                };
                (call, result, duration)
            });
        }
        // Buffered polls all the jobs but yields in provider order. This is one turn
        // task, not detached work; cancellation drops all outstanding futures.
        emit(
            &self.events,
            AgentEvent::StateChanged {
                state: AgentState::ExecutingTool,
            },
        );
        let results = ordered_reads(reads, lane);
        futures_util::pin_mut!(results);
        while let Some((call, result, duration)) = results.next().await {
            if self.cancel.is_cancelled() {
                return false;
            }
            if let Some(micros) = duration {
                self.metrics.tool(micros);
            }
            self.checkpoint_metrics();
            match result {
                Ok(output) => self.finish_call(&call, output).await,
                Err(ToolError::Cancelled) => return false,
                Err(err) => self.finish_call(&call, error_output(&err)).await,
            }
        }
        true
    }
}

#[cfg(test)]
mod local_file_pipeline_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use tokio::time::{Duration, Instant, sleep};

    #[tokio::test(start_paused = true)]
    async fn local_file_pipeline_refills_but_never_exceeds_the_adaptive_window() {
        let n = 96;
        async fn run(n: usize, lane: ReadLane) -> (Duration, usize) {
            let peak = AtomicUsize::new(0);
            let active = AtomicUsize::new(0);
            let started = Instant::now();
            let mut output = Vec::new();
            for start in (0..n).step_by(lane.window()) {
                let wave = (start..n.min(start + lane.window()))
                    .map(|i| {
                        let (peak, active) = (&peak, &active);
                        async move {
                            let live = active.fetch_add(1, SeqCst) + 1;
                            peak.fetch_max(live, SeqCst);
                            sleep(Duration::from_millis(if i % 32 == 0 { 80 } else { 10 })).await;
                            active.fetch_sub(1, SeqCst);
                            if i % 13 == 0 { Err(i) } else { Ok(i) }
                        }
                    })
                    .collect();
                let stream = ordered_reads(wave, lane);
                futures_util::pin_mut!(stream);
                while let Some(x) = stream.next().await {
                    output.push(x);
                }
            }
            assert_eq!(
                output,
                (0..n)
                    .map(|i| if i % 13 == 0 { Err(i) } else { Ok(i) })
                    .collect::<Vec<_>>()
            );
            assert_eq!(active.load(SeqCst), 0);
            (started.elapsed(), peak.load(SeqCst))
        }
        let old = run(n, ReadLane::Ordinary).await;
        let new = run(n, ReadLane::LocalFile).await;
        assert_eq!(old.1, 4);
        assert_eq!(new.1, ReadLane::LocalFile.width());
        assert!(new.0 <= old.0);
        eprintln!(
            "96 synthetic local reads (virtual service time): four-wide {:?}, adaptive {:?}; max live {} -> {}",
            old.0, new.0, old.1, new.1
        );
    }
    #[test]
    fn local_file_pipeline_does_not_widen_external_or_expensive_tools() {
        let registry = quench_tools::ToolRegistry::with_builtin();
        assert_eq!(
            ReadLane::for_tool(registry.get("read_file")),
            ReadLane::LocalFile
        );
        for name in [
            "glob",
            "grep_search",
            "run_command",
            "write_file",
            "web_search",
            "unknown",
        ] {
            assert_eq!(ReadLane::for_tool(registry.get(name)), ReadLane::Ordinary);
        }
    }
}
