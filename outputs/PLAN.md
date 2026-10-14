# fay：Rust 桌面 Agent 首版

用户已明确：首版只支持 macOS；应用调用 Git 创建 worktree；切换任务或最小化后继续运行；Agent 区域直接内嵌已安装的 Claude Code、Codex、pi 原版终端界面。

## 实现范围

- Rust + GPUI Kit 0.7.3。界面采用 shadcn 风格的浅色中性配色。侧栏依次为新会话、待处理、项目，下方显示会话。页面淡入和项目展开动效遵守 macOS 的减少动态效果设置。
- 每个任务绑定一个 Git worktree 和一个保留在内存中的 PTY 进程。切换界面不会重新启动 CLI。
- CLI 自己显示对话、历史、工具执行和权限询问。应用不实现模型 API、聊天协议或自定义审批流程。
- 文件树和简单编辑器可以展开；另一个 shell 终端也在当前 worktree 中启动。
- 应用接收 CLI 生命周期通知，用于更新待处理列表。任务完成后保持终端进程，用户可以继续输入。
- 待处理入口显示未读数量角标，会话行显示未读圆点；打开后标记已读，仍等待回答的任务保留在待处理。已读状态在重启和同步后保留。
- 用户可主动归档会话，或勾选完成。仅清理 Fay 创建的干净独占 worktree；导入、主仓库及共享目录保留。归档正文只读且可搜索，Agent 自动完成不会触发清理。
- SQLite 保存任务信息。退出应用会停止进程，worktree 保留；重开后通过 CLI 自己的恢复功能进入会话。
- 完成事件触发 macOS 原生通知，通知携带任务 ID；点击后打开对应会话并激活窗口。同一轮重复事件不会重复提醒。
- 自动导入本机 Claude Code、Codex 主会话，包括 Codex 桌面会话与归档；保留原生 ID，重复同步不会重复导入。历史会话在原目录恢复，新会话才创建 worktree。
- 项目按 Git 共用仓库和 worktree 注册信息归类；普通目录不生成项目，其会话继续保留在全部会话和搜索中。
- 全局搜索覆盖所有已导入会话和 Fay 任务的名称、描述、对话正文。正文来自 CLI 本地会话记录，以任务所属工作目录或会话 ID 校验，保存在本地 SQLite 索引中。

## 启动和通知

| CLI | 原版界面 | 待处理通知 |
| --- | --- | --- |
| Claude Code | 直接启动 `claude`，使用任务路径作为工作目录 | 通过本次启动的 `--settings` 添加 SessionStart、UserPromptSubmit、Stop、StopFailure、PermissionRequest 和工具结束通知 |
| Codex | 直接启动 `codex --no-alt-screen --no-daemon` | 本次启动的 `notify` 命令报告完成，只读核对本地会话元数据以排除辅助会话；终端响铃报告需要关注 |
| pi | 直接启动 `pi`，固定会话文件 | 本次启动加载小型 extension，观察 agent_start 和 agent_settled |

这些配置只用于当前 CLI 进程，不改写全局配置文件。Codex 本次进程的 `notify` 会替换它原先配置的通知命令。用户已有认证、模型和权限选择继续由 CLI 管理。组织策略禁用 hooks 时，自动待处理通知可能不可用。终端响铃只能表示需要关注，不能保证每次都对应权限问题。

新建任务第一次启动会把任务描述作为 CLI 的位置参数；导入的会话首次启动直接恢复原生会话，不会再次发送旧提示词。后续输入直接发送到原版 CLI。Claude Code 按记录的 session ID 恢复；Codex 按通知里的 thread ID 恢复，尚未拿到 ID 时使用当前 worktree 的 `resume --last`；pi 使用任务专属会话文件。

## 文件范围

- `src/agent/mod.rs`：本机可执行文件发现、原版 CLI 启动参数、通知接收。
- `src/terminal.rs`：PTY、ANSI 解析、输入、缩放、进程生命周期。
- `src/ui/terminal.rs`：原生终端渲染、键盘和 macOS 文本输入接口。
- `src/app.rs`：新建任务、待处理、任务切换、文件树和编辑器。
- `src/task.rs`、`src/store.rs`：任务状态及本地持久化。
- `src/history.rs`：本地历史发现、元信息提取和项目归类。
- `src/search.rs`：读取任务对应的 Claude Code、Codex、pi 本地会话正文。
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
7. Agent 完成后发送原生系统通知；点击通知回到对应会话。通知受 macOS 权限和专注模式控制。
8. Command-K 打开全局搜索，名称、描述和正文都可命中；点击结果或回车进入会话，历史正文在重开应用后仍可搜索。

终端夹具可以验证进程行为，但不能代替真实 CLI、中文输入法和原生窗口验收。具体结果见 README。

## 官方资料

- [GPUI Kit](https://gpui-kit.com/)
- [shadcn 主题](https://ui.shadcn.com/docs/theming)
- [Claude Code hooks](https://code.claude.com/docs/en/hooks)
- [Codex 配置参考](https://developers.openai.com/codex/config-reference)
- [pi extension 生命周期](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/extensions.md)
