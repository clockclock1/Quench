## 改动说明
<!-- 简要说明改了什么、为什么改 -->

## 影响范围
- [ ] `quench-tools`（沙箱 / 内置工具 / worktree）
- [ ] `quench-core`（运行时 / LLM / 会话存储 / ACP / 压缩）
- [ ] `quench-cli`（CLI / 全屏 TUI）
- [ ] `quench-ui`（GPUI 桌面端）
- [ ] `quench-eval` / 文档 / CI

## 自检清单（请对照 `CONTRIBUTING.md` 与 `AGENTS.md`）
- [ ] 遵守单向依赖拓扑（库层零 GUI，`quench-ui` 不直接依赖 `quench-tools`）
- [ ] 未在 GPUI 主线程执行阻塞 IO/网络/进程操作，无新增每帧热路径全量克隆/排序/重建缓存
- [ ] 弹窗/下拉/菜单等浮层已 `.occlude()` 防鼠标穿透；未破坏双主题风格（Claude Code / 淬钢）且未重新引入 IDE 模式
- [ ] 全屏 TUI 模式下未向 `stderr` 输出日志；兼容 Windows `conhost.exe` 与 `En/ZhCn/ZhTw` 本地化
- [ ] 若新增/修改 `AppSettings`，已同步检查桌面端与 TUI（含 `/settings` 与模型窗口元数据保留）
- [ ] 涉及文件读写均经过 `WorkspaceRoot` 沙箱，无明文密钥/敏感信息泄漏
- [ ] 已补充隔离测试（`tempfile` / `portable.txt`），未触碰真实用户数据且未删减已有断言

## 本地验证结果
```text
cargo fmt --all -- --check
cargo clippy -p quench-tools -p quench-core -p quench-cli -p quench-eval --all-targets -- -D warnings
cargo test -p quench-tools -p quench-core -p quench-cli -p quench-eval
cargo clippy -p quench-ui --all-targets -- -D warnings -A unknown-lints -A clippy::large-unopt-stack-frames
cargo test -p quench-ui --lib
```
<!-- 涉及 UI 视觉、主题切换或 TUI 渲染时，请附上前后截图或实测说明 -->
