//! Ordered, bounded overlap for trusted side-effect-free workspace reads.
//! Complex tools always use the regular two-phase approval/execution path.
use super::*;
use futures_util::{StreamExt, stream};

pub(super) const MAX_READS: usize = 4;

impl TurnRunner {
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
        if explicit {
            return Some(false);
        }
        self.web_request_scope
            .as_ref()
            .filter(|scope| scope.permits(&self.config, name, input, detail))
            .map(|_| name == "web_fetch")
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
        let mut results = stream::iter(reads).buffered(MAX_READS);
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
