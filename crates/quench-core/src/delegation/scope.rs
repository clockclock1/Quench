//! Capability narrowing shared by one-shot and persistent delegation. Scope checks
//! wrap the original two-phase edit tools; they never replace approval or sandbox checks.
use async_trait::async_trait;
use quench_tools::{Tool, ToolContext, ToolError, ToolOutput, ToolPreparation, ToolSpec};
use serde_json::Value;
use std::path::Path;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RoleAccess {
    Inspect,
    Research,
    General,
    Tests,
    Docs,
}

impl RoleAccess {
    pub(crate) fn wrap(self, tool: Arc<dyn Tool>) -> Option<Arc<dyn Tool>> {
        let name = tool.spec().name;
        if self == Self::General
            || super::inspection_tool(&name)
            || (self == Self::Research && crate::network_tools::is_web(&name))
        {
            return Some(tool);
        }
        if matches!(self, Self::Docs | Self::Tests)
            && matches!(name.as_str(), "write_file" | "edit_file")
        {
            return Some(Arc::new(ScopedEdit {
                inner: tool,
                scope: self,
            }));
        }
        None
    }

    fn allows(self, path: &Path) -> bool {
        // Only workspace-relative normal components. Exclude dot directories,
        // instruction files, generated dependencies, and Windows data-stream names.
        if path.components().any(|c| {
            !matches!(c, std::path::Component::Normal(_))
                || c.as_os_str().to_str().is_none_or(|s| {
                    s.starts_with('.')
                        || s.contains(':')
                        || matches!(
                            s.to_ascii_lowercase().as_str(),
                            "target" | "node_modules" | "vendor"
                        )
                })
        }) {
            return false;
        }
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if crate::instructions::INSTRUCTION_FILES
            .iter()
            .any(|file| file.eq_ignore_ascii_case(&name))
            || matches!(
                name.as_str(),
                "gemini.md" | "copilot-instructions.md" | "skill.md"
            )
        {
            return false;
        }
        let ext = path
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let in_dir = |dirs: &[&str]| {
            path.parent().is_some_and(|p| {
                p.components().any(|c| {
                    c.as_os_str()
                        .to_str()
                        .is_some_and(|s| dirs.contains(&s.to_ascii_lowercase().as_str()))
                })
            })
        };
        match self {
            Self::Tests => {
                matches!(
                    ext.as_str(),
                    "rs" | "py"
                        | "pyi"
                        | "js"
                        | "jsx"
                        | "ts"
                        | "tsx"
                        | "mjs"
                        | "cjs"
                        | "go"
                        | "rb"
                        | "php"
                        | "cs"
                        | "java"
                        | "kt"
                        | "cpp"
                        | "cc"
                        | "c"
                        | "swift"
                        | "dart"
                        | "exs"
                        | "scala"
                ) && (in_dir(&["test", "tests", "__tests__", "spec", "specs"])
                    || stem.starts_with("test_")
                    || stem.ends_with("_test")
                    || stem.ends_with("_spec")
                    || stem.ends_with(".test")
                    || stem.ends_with(".spec"))
            }
            Self::Docs => {
                matches!(ext.as_str(), "md" | "rst" | "adoc" | "asciidoc")
                    || name == "readme"
                    || (ext == "txt" && (in_dir(&["docs", "doc"]) || stem == "readme"))
            }
            _ => false,
        }
    }
}

struct ScopedEdit {
    inner: Arc<dyn Tool>,
    scope: RoleAccess,
}

impl ScopedEdit {
    fn target(&self, input: &Value, ctx: &ToolContext) -> Result<std::path::PathBuf, ToolError> {
        let path = input
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidInput("expected a workspace file path".into()))?;
        let target = ctx.workspace.resolve_for_write(path)?;
        if !target
            .strip_prefix(ctx.workspace.root())
            .is_ok_and(|rel| self.scope.allows(rel))
        {
            return Err(ToolError::InvalidInput("This file is outside the role's edit scope; return the requested change to the parent.".into()));
        }
        Ok(target)
    }
}
#[async_trait]
impl Tool for ScopedEdit {
    fn spec(&self) -> ToolSpec {
        self.inner.spec()
    }
    async fn prepare(
        &self,
        input: &Value,
        ctx: &ToolContext,
    ) -> Result<ToolPreparation, ToolError> {
        self.target(input, ctx)?;
        self.inner.prepare(input, ctx).await
    }
    async fn execute(
        &self,
        input: Value,
        preparation: ToolPreparation,
        ctx: &ToolContext,
    ) -> Result<ToolOutput, ToolError> {
        let target = self.target(&input, ctx)?;
        if !matches!(&preparation,ToolPreparation::NeedsDiffApproval {staged,..} if staged.target_path == target)
        {
            return Err(ToolError::InvalidInput(
                "Scoped edits require the original staged diff and unchanged target.".into(),
            ));
        }
        self.inner.execute(input, preparation, ctx).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scoped_edits_expose_only_real_bounded_tools_and_keep_the_diff_gate() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ToolContext {
            call_id: "fixture".into(),
            workspace: quench_tools::WorkspaceRoot::new(dir.path()).unwrap(),
            cancel: tokio_util::sync::CancellationToken::new(),
            output_tx: None,
        };
        for (scope, allowed, forbidden) in [
            (RoleAccess::Tests, "tests/widget.rs", "src/widget.rs"),
            (RoleAccess::Docs, "docs/guide.md", "src/widget.rs"),
        ] {
            let mut tools = quench_tools::ToolRegistry::new();
            for t in quench_tools::builtin_tools()
                .into_iter()
                .filter_map(|t| scope.wrap(t))
            {
                tools.register(t);
            }
            assert_eq!(
                tools.names(),
                [
                    "edit_file",
                    "glob",
                    "grep_search",
                    "read_file",
                    "write_file"
                ]
            );
            let writer = tools.get("write_file").unwrap();
            let input = |path: &str| serde_json::json!({"path":path,"content":"fixture"});
            for bad in [
                forbidden,
                "AGENTS.md",
                "mEmOrY.md",
                ".git/config",
                ".quench/tests/example.rs",
            ] {
                assert!(writer.prepare(&input(bad), &ctx).await.is_err(), "{bad}");
            }
            let ok = input(allowed);
            let staged = writer.prepare(&ok, &ctx).await.unwrap();
            assert!(matches!(staged, ToolPreparation::NeedsDiffApproval { .. }));
            assert!(!dir.path().join(allowed).exists());
            assert!(
                writer
                    .execute(input(forbidden), staged.clone(), &ctx)
                    .await
                    .is_err()
            );
            assert!(
                writer
                    .execute(ok.clone(), ToolPreparation::Ready, &ctx)
                    .await
                    .is_err()
            );
            writer.execute(ok, staged, &ctx).await.unwrap();
            assert_eq!(
                std::fs::read_to_string(dir.path().join(allowed)).unwrap(),
                "fixture"
            );
            assert!(!dir.path().join(forbidden).exists());
        }
    }
}
