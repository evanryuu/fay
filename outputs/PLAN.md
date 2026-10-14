# fay：Rust 桌面 Agent 首版

用户已明确：首版只支持 macOS；应用调用 Git 创建 worktree；切换任务或最小化后继续运行；Agent 区域直接内嵌已安装的 Claude Code、Codex、pi 原版终端界面。

## 实现范围

- Rust + GPUI Kit 0.7.3。主界面是任务列表、待处理入口和当前任务的 CLI 终端。
- 每个任务绑定一个 Git worktree 和一个保留在内存中的 PTY 进程。切换界面不会重新启动 CLI。
- CLI 自己显示对话、历史、工具执行和权限询问。应用不实现模型 API、聊天协议或自定义审批流程。
- 文件树和简单编辑器可以展开；另一个 shell 终端也在当前 worktree 中启动。
- 应用接收 CLI 生命周期通知，用于更新待处理列表。任务完成后保持终端进程，用户可以继续输入。
- SQLite 保存任务信息。退出应用会停止进程，worktree 保留；重开后通过 CLI 自己的恢复功能进入会话。

## 启动和通知

| CLI | 原版界面 | 待处理通知 |
| --- | --- | --- |
| Claude Code | 直接启动 `claude`，使用任务路径作为工作目录 | 通过本次启动的 `--settings` 添加 SessionStart、UserPromptSubmit、Stop、StopFailure、PermissionRequest 和工具结束通知 |
| Codex | 直接启动 `codex --no-alt-screen --no-daemon` | 本次启动的 `notify` 命令报告完成，只读核对本地会话元数据以排除辅助会话；终端响铃报告需要关注 |
| pi | 直接启动 `pi`，固定会话文件 | 本次启动加载小型 extension，观察 agent_start 和 agent_settled |

这些配置只用于当前 CLI 进程，不改写全局配置文件。Codex 本次进程的 `notify` 会替换它原先配置的通知命令。用户已有认证、模型和权限选择继续由 CLI 管理。组织策略禁用 hooks 时，自动待处理通知可能不可用。终端响铃只能表示需要关注，不能保证每次都对应权限问题。

任务第一次启动会把任务描述作为 CLI 的位置参数。后续输入直接发送到原版 CLI。Claude Code 按记录的 session ID 恢复；Codex 按通知里的 thread ID 恢复，尚未拿到 ID 时使用当前 worktree 的 `resume --last`；pi 使用任务专属会话文件。

## 文件范围

- `src/agent/mod.rs`：本机可执行文件发现、原版 CLI 启动参数、通知接收。
- `src/terminal.rs`：PTY、ANSI 解析、输入、缩放、进程生命周期。
- `src/ui/terminal.rs`：原生终端渲染、键盘和 macOS 文本输入接口。
- `src/app.rs`：新建任务、待处理、任务切换、文件树和编辑器。
- `src/task.rs`、`src/store.rs`：任务状态及本地持久化。
- `src/worktree.rs`、`src/editor.rs`：Git worktree、文本打开及冲突检查。
- `tests/native_terminal.rs`、`tests/fixtures/tui.py`：终端与通知的行为测试。
- `work/`：隔离工具链、临时仓库和验证资料。
- `outputs/`：应用、源码包及交付文档。

本项目独立维护，不涉及其他业务项目。GitHub 私有仓库：`evanryuu/fay`。

## 验收标准

1. 新建任务在选定提交创建独立 worktree，主工作目录的未提交修改不受影响。
2. 内嵌界面运行原版 CLI，输入和权限处理直接交给 CLI。
3. 切换任务、最小化后 CLI 继续；完成通知进入待处理；返回时保持同一个进程。
4. 文件可以打开、编辑和保存。检测到 Agent 修改了磁盘文件时，编辑器拒绝覆盖。
5. 独立 shell 的工作目录是当前 worktree。
6. 应用退出时停止进程；重开时不会错误地把旧进程显示为仍在运行。

终端夹具可以验证进程行为，但不能代替真实 CLI、中文输入法和原生窗口验收。具体结果见 README。

## 官方资料

- [GPUI Kit](https://gpui-kit.com/)
- [Claude Code hooks](https://code.claude.com/docs/en/hooks)
- [Codex 配置参考](https://developers.openai.com/codex/config-reference)
- [pi extension 生命周期](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/extensions.md)
