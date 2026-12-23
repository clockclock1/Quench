# 子代理运行面板：阅读一次委派

从当前对话的代理抽屉查看运行。**一行是一次委派，不是一个角色或一段可复用的聊天。** 在同一个 worker 上继续工作会生成另一条运行记录；查看其历史报告不会重新执行任务。

- **需关注**：受阻、达到限制、失败，或重连后结果未确认。每行仍显示真实状态；“未确认”不等于失败，也不等于仍在运行。
- **进行中**：排队或正在执行。可查看最近一条已记录的活动，而不用为每个任务打开详情。
- **历史记录**：已经返回或取消。结果预览取这一次运行的报告首行；没有报告时不猜测。
- **运行详情**：顶部为任务、状态、时长和实际记录的模型信息，随后是本次报告、关联运行、事件轨迹。关联行可打开直接上级、直接子任务或同一 worker 的其他执行。不会跳走主对话。

## 数据边界

每个面板只索引当前父对话的 `work_runs`；`WorkSnapshot.id` 标识一次运行，`details.parent_job` 标识直接委派关系，`worker` 标识可复用的子会话。关联显示使用这些 ID，不使用标题、角色、模型名或时间相近程度猜测。未记录的关联保持缺省。面板不加载其他会话的正文，不读取隐藏推理或原始工具参数，不新增工具、权限、并发额度或后台执行。

## 设计参考

比较的是 PI-Desktop 的界面分工，而不是移植其实现：

- [任务面板](https://github.com/vastsa/PI-Desktop/blob/c727cbef3e075de65ab85aabdc3d0e6610fe43d4/apps/desktop/src/components/TaskDockSubagentsPanel.tsx)：浓缩呈现执行身份、当前状态和用时，细节由打开面板承载。
- [委派行](https://github.com/vastsa/PI-Desktop/blob/c727cbef3e075de65ab85aabdc3d0e6610fe43d4/apps/desktop/src/features/chat/transcript/SubagentRowCard.tsx) 与[子代理记录页](https://github.com/vastsa/PI-Desktop/blob/c727cbef3e075de65ab85aabdc3d0e6610fe43d4/apps/desktop/src/components/workpanel/SubagentTranscriptTab.tsx)：把父对话中的摘要与按运行查看的详细记录分开。Quench 显示自己的结构化运行快照，而非复制完整子对话。
- [模型与推理档位 ADR](https://github.com/vastsa/PI-Desktop/blob/c727cbef3e075de65ab85aabdc3d0e6610fe43d4/docs/adr/0202-effective-subagent-thinking-metadata.md)：展示记录到的模型信息，不按父对话设置反推旧记录。
- [深色任务卡](https://github.com/vastsa/PI-Desktop/blob/c727cbef3e075de65ab85aabdc3d0e6610fe43d4/docs/public/screenshots/subagent-presence/card-dark-reduced-motion.png) 与[浅色详情页](https://github.com/vastsa/PI-Desktop/blob/c727cbef3e075de65ab85aabdc3d0e6610fe43d4/docs/public/screenshots/subagent-presence/transcript-light.png)：参考摘要与详情的信息层次，不复制图形资产。Quench 继续把子任务放在父对话中，不显示在主侧栏。
