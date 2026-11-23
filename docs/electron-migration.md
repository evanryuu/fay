# 桌面界面迁移到 Electron

把 Fay 的桌面界面从 GPUI 换成 Electron + React，Rust 后台服务和核心库保留。2026-11-23 确定方案。

## 已定的方向

| 问题 | 决定 |
|---|---|
| 框架 | Electron。只比框架能力：自带 Chromium、DevTools、跨平台一致；Mac 上也用 Chromium |
| 新旧界面共存 | 并行开发，功能对齐、用顺手之后再删 GPUI 界面 |
| 调用 Rust 核心 | napi-rs 原生模块 `fay-node`，在 Electron 主进程里加载 |
| 终端 | xterm.js；后台服务新增原始输出流和重连缓冲，alacritty 留在后台服务里 |
| 界面技术栈 | React + Vite + Tailwind + Radix |
| 会话流程规则 | 抽到 Rust 核心新模块 `src/core/workflow/`，GPUI 和 `fay-node` 都调用它，始终只有一份 |
| 两个应用共用后台服务 | 开发时 Electron 用独立的数据目录；试用时两个应用用同一次构建的 `fay` 二进制，同一时间只开一个窗口 |

## 目标结构

- **`fay`**：Rust 可执行文件，不含 GPUI。后台服务、MCP、hook、`fay spawn` 等命令行。打包进 Electron 应用，名字仍叫 `fay`。
- **`fay-node`**：napi-rs 原生模块，封装存储、后台服务客户端、worktree、搜索、Meegle、Slack、外部同步、语音输入和会话流程。
- **Electron 主进程**：窗口、菜单、快捷键、系统通知、文件对话框、剪贴板，通过带类型的 IPC 交给界面。
- **界面**：React 页面；终端用 xterm.js；需求水滴面板在功能对齐之后做。

## 假设表

| # | 假设 | 证据 | 状态 |
|---|---|---|---|
| 1 | 界面进程直接读写 SQLite、导入历史、建删 worktree、调 Meegle，不全经过后台服务 | `src/app/workspace/mod.rs:288`、`pages/search.rs:73`、`lifecycle.rs:83` | 已核实 |
| 2 | 窗口占有后台服务时是唯一写任务状态的进程，同一时间只允许一个窗口占有 | `src/core/daemon/server.rs:166-197`、`:379-400` | 已核实 |
| 3 | 后台服务里的 alacritty 直接回答终端查询（设备属性、光标位置、颜色、窗口尺寸） | `src/core/terminal/mod.rs:93-124` | 已核实 |
| 4 | PTY 原始字节解析完就丢弃，没有保存 | `src/core/terminal/mod.rs:219` | 已核实 |
| 5 | 等授权检测（响铃）、带括号的粘贴、退出检测依赖后台服务的终端模拟，alacritty 必须保留 | `terminal/mod.rs:97-99`、`agent/mod.rs:346-348`、`terminal/mod.rs:297-310` | 已核实 |
| 6 | `fay` 可执行文件目前必须带 GPUI 才能编译 | `Cargo.toml:21` | 已核实 |
| 7 | hook、MCP 配置、Codex 通知写的是后台服务可执行文件的绝对路径；`fay spawn` 靠把它的目录加进 PATH | `src/core/agent/mod.rs:141-209`、`:152-173` | 已核实 |
| 8 | 后台服务版本号 = 包版本 + 可执行文件修改时间 | `src/core/daemon/mod.rs:22-30` | 已核实 |
| 9 | xterm.js 能吞掉终端查询、不自己回答，避免和 alacritty 重复回答 | 阶段 0 实测 | 已核实 |
| 10 | 原始字节环形缓冲重放能在窗口重开时恢复 Claude Code / Codex 的画面 | 阶段 0 实测（Claude Code、vim、大量输出；Codex 未测） | 已核实 |
| 11 | Electron 里 CSS 合成层动画的 CPU 占用明显低于 GPUI | 阶段 0 重测：一个转圈图标加满屏文字，Electron 11.1%，GPUI 20.0%（缓存）/ 36.4%（不缓存） | 已核实，限于「少量动画、页面内容多」的场景 |
| 12 | napi-rs 模块能在 Electron 主进程里跑现有阻塞 IO、后台线程，并把事件推给 JS | 阶段 0 实测 | 已核实 |
| 13 | Electron 系统通知支持点击后打开对应会话 | 阶段 0 实测 | 待测 |

任何一条待测项测不通，停下来回头重新设计，不在原地打补丁。

## 阶段

### 阶段 0：技术验证

在 `spike/` 里做一次性验证代码，结论写回本文件，验证代码不合进 main。

2026-11-23 结果（Electron 45.4.1、xterm.js 6.0.0、gpui-kit 0.7.3，MacBook Pro 内建 XDR 屏加外接 4K 60Hz 屏）：

| # | 结论 | 依据 |
|---|---|---|
| 9 | 通过。不吞查询时 DA1、DA2、光标位置、状态、背景色、粘贴模式都收到两份回答；在 xterm.js 里注册解析处理器吞掉后，每种只剩 alacritty 的一份 | `spike/query_probe.py` 在 xterm.js 连着的 PTY 里发查询并记录收到的字节 |
| 10 | 通过。8 MB 输出（4 MB 缓冲已截断）、vim 全屏、Claude Code 主界面三种场景，重放后 xterm.js 画面和 alacritty 画面逐行比较 0 处差异 | 规范化制表符和行尾空格后逐行比较 |
| 11 | **作废，待重测**。第一次测量时用户在操作电脑，GPUI 测试窗口多数时候不在最前面，macOS 对被遮挡的窗口会停止绘制；唯一一次 GPUI 窗口确实在最前面时，不缓存加 600 行冲到 46.9%。原始数据：24 个转圈和呼吸动画：GPUI 3.5% 到 4.1%，Electron 9.6% 到 13.6%；加 600 行静态内容后 GPUI 不缓存 10.7% 到 17.5%、缓存 4.2% 到 5.4%，Electron 12.3% 到 12.5%；Electron 时 WindowServer 多 10 到 15 个百分点 | `spike/measure.py` 用进程累计 CPU 时间算 30 秒平均，每种两轮；测量时用户在操作电脑，窗口所在屏幕的刷新率未固定 |
| 12 | 通过。Electron 主进程里通过 napi 打开数据库读到 693 个会话，后台服务启动并连上 735 毫秒；Rust 后台线程持续把 PTY 数据推给 JS | `probeCore`、`PtySession` |
| 13 | 未测。需要人点击系统通知 | — |

第 10 条的遗留风险：全屏程序持续刷新超过 4 MB 时，缓冲区可能截掉进入全屏模式的指令。阶段 1 在重放内容前按 alacritty 当前的终端模式补上模式设置序列。

第 11 条重测（两边窗口置顶、同一块屏幕、测量期间不操作电脑；只采用测试应用确实是活动应用的轮次）：

| 情况（600 行静态文字） | 应用自身 CPU | WindowServer |
|---|---|---|
| GPUI，1 个转圈，静态内容缓存 | 20.0% | 43.6% |
| GPUI，1 个转圈，静态内容不缓存 | 36.4% | 45.1% |
| Electron，1 个转圈 | 11.1% | 44.2% |
| Electron，24 个动画 | 15.5% | 46.8% |
| 静止 | GPUI 1.0%，Electron 0.1% | — |

GPUI 每一帧重建整个窗口的绘制清单，成本随屏幕上的图元数量增长；Fay 里一个转圈图标占 18% 左右的 CPU（用户观察，焦点离开窗口图标停转后 CPU 回落）就是这个原因。Electron 的合成层动画不重画页面，成本基本不随页面内容变化，但一个转圈仍要 11% 左右，所以新界面也不做常驻动画：只有运行中、等授权这类状态才动，液体面板没有东西在动时停止渲染。

### 阶段 1：Rust 侧准备

- `Cargo.toml`、`src/app/main.rs`：去掉 `required-features`，GPUI 窗口启动代码只在 `desktop` feature 下编译，`--no-default-features` 能编出含全部命令行模式的 `fay`。
- `src/core/terminal/mod.rs:219`：解析前把原始字节写进环形缓冲区并广播给订阅者。
- `src/core/daemon/{mod,server,client}.rs`：新增「订阅输出」（推送 base64 编码的原始字节）和「取回缓冲」两个请求，现有请求不改。
- 新建 `crates/fay-node/`，加入 Cargo workspace。
- 新建 `src/core/workflow/`，一次搬一个流程，每个流程：补单元测试锁住行为 → GPUI 改成调用它 → 在真实 GPUI 窗口里走一遍。顺序：
  1. 写库线程和 Agent 事件落库（`src/app/workspace/mod.rs:285-313`、`sync.rs:334`）
  2. 建会话（`lifecycle.rs:39`）
  3. 归档和完成（`lifecycle.rs:744`、`:761`、`:825`）
  4. 历史导入和外部事件导入（`sync.rs:371`、`:91`）
  5. 切换后台服务（`lifecycle.rs:404-486`）
  6. 退出收尾（`lifecycle.rs:684-715`）

阶段 1 已完成（2026-11-23）：`fay` 可以不带 GPUI 编译；后台服务支持订阅原始输出；`fay::workflow` 里有 `persist`、`events`、`notice`、`create`、`archive`、`import`、`switch`、`quit` 八个部分，GPUI 已改为调用它们，每个流程都在真实 GPUI 窗口里走过（切换确认框、停止所有任务两处只有单元测试）。

### fay-node 的设计

`crates/fay-node` 导出一个 `Fay` 控制器，持有 GPUI `Workspace` 里和界面无关的那一半：

- **状态**：`Store`、`Persister`、占有的后台服务 `Client`、全部会话 `Vec<Task>`，以及每个会话接着的 Agent 终端（`RemoteTerminal`、当前一轮的 run、是否正在归档）。
- **线程**：napi 调用在 JS 主线程上；建 worktree、归档、导入、搜索这些阻塞操作放到 Rust 线程，以 Promise 返回；后台服务的通知在一个线程里接收，按 `workflow::events` 落到会话上。
- **推给 JS 的事件**：`tasks`（整份会话列表）、`output`（某个会话终端的原始字节）、`closed`、`notice`（要弹的系统通知）、`dismiss`、`error`、`status`（导入进度、后台服务版本提示）。
- **调用**：建会话、在目录直接开会话、恢复、标记已读和待处理、重命名、归档和完成、取消归档、接上终端（返回重放内容）、写入和调整终端大小、搜索、待处理预览、导入历史、切换后台服务、退出。

界面里只有界面状态：选中、标签、筛选、表单、展开收起。系统通知、菜单、快捷键、文件对话框由 Electron 主进程做。

### desktop 目录

`desktop/` 是 electron-vite 项目：`src/main`（主进程，加载 `fay_node.node`，转发事件）、`src/preload`（带类型的 contextBridge）、`src/renderer`（React + Tailwind + Radix）。开发时 `npm run native` 编译 `fay-node` 并复制成 `desktop/native/fay_node.node`；开发数据目录用 `FAY_DATA` 指向独立目录。

### 阶段 2：Electron 应用逐页实现

外壳、侧栏、会话页（终端）→ 新会话 → 待处理、搜索 → 文件面板和编辑器（CodeMirror 6）→ 待办、Meegle、Slack → 外部同步、历史导入、设置 → 语音输入、系统通知、菜单和快捷键 → 后台服务切换提示条、退出流程。

已完成（2026-11-23）：8 页都已实现，每页在真实 Electron 窗口里用独立数据目录和假 CLI 走过一遍。待办、外部同步、语音的规则先搬进 `src/core/workflow/{todos,external}.rs` 和 `src/core/voice.rs`，GPUI 改为调用它们。`npm run package` 打出 `Fay Preview.app`（`com.local.fay.preview`），不覆盖已安装的 fay。

还没验证：真实 Meegle 和 Slack 账号下的待办数据、打包后的语音识别（需要麦克风和语音识别授权）、点击系统通知打开会话（假设 13）。

### 阶段 3：切换

electron-builder 打包，bundle id 沿用 `com.local.fay`；CI 加 Node 构建和 `fay-node` 测试；确认功能对齐后删除 `src/app` 的 GPUI 代码和 gpui-kit 依赖。

已完成（2026-11-23）：用户试用后确认可以切换。先按三轮功能对照补齐和 GPUI 版的差异（终端按键、鼠标和滚轮、右键菜单、Option 点击链接、焦点、工作目录终端、通知重发、欢迎页插画等），再删除 `src/app` 下的 GPUI 界面和 gpui-kit、smol、chrono、rust-embed、objc2-user-notifications 依赖。`src/app/main.rs` 只剩命令行；`scripts/package-macos.sh` 打包 Electron 版 `fay.app`（`com.local.fay`），包里的 `fay` 负责后台服务和命令行。应用本身的可执行文件也叫 `fay`：旧会话的 hook 和 MCP 配置里写的就是这个路径，带着命令行参数被调用时，主进程把参数转交给包里的 `fay`，不开窗口。Chromium 的缓存放在 `~/Library/Application Support/fay-electron`，不和 Fay 的数据目录混在一起。


## 改动范围

- 可以改：`desktop/`、`crates/fay-node/`、`spike/`、`Cargo.toml`、`src/app/main.rs`（只做按 feature 拆分）、`src/app/workspace/` 里包含会话流程规则的文件（只把规则换成调用核心模块）、`src/core/workflow/`、`src/core/terminal/mod.rs`（加原始字节输出）、`src/core/daemon/{mod,server,client}.rs`（只新增请求）、`scripts/`、`.github/workflows/ci.yml`、README。
- 阶段 3 之前不动：存储结构、现有 socket 请求、hook 和 MCP 的格式、GPUI 的界面部分。

## 兼容红线

- 数据目录、SQLite 表结构、socket 已有请求不变；切换之前 GPUI 版用同一份数据始终正常工作。
- GPUI 版改用核心流程模块前后，行为完全一致。
- alacritty 留在后台服务里，是终端查询的唯一回答方；等授权检测、粘贴、退出检测行为不变。
- 命令行入口和参数不变，可执行文件仍叫 `fay`。
- 同一时间只有一个窗口占有后台服务，只有一个写入方。
- 外部 Claude 同步只在默认数据目录下自动开启。

## 验收

- CPU：同一组动画在 GPUI 版和 Electron 版里用 `top` 各采样 30 秒对比。
- 终端：真实 Claude Code 会话里测中文输入法、粘贴文字和图片、选中复制、Option 点击链接、调整大小、关窗重开恢复画面；`printf '\e[c'` 只收到一次回答。
- 功能对齐：按 GPUI 功能盘点逐项在真实应用里操作。
- Rust：`cargo test --no-default-features` 全绿；`tests/daemon.rs` 补订阅输出和取回缓冲的测试；`--no-default-features` 能编出 `fay`；每个搬进 `workflow` 的规则都有测试。
- GPUI 回归：搬完后在 GPUI 里走一遍建会话、归档、完成并删除 worktree、切换后台服务、导入历史、退出。
- `fay-node`：Node 集成测试对临时数据目录读会话、启动终端。
- 打包：从 /Applications 启动，hook 指向包内 `fay`，通知授权正常，后台服务切换正常。

## 最简替代方案

- 终端重连恢复：先用环形缓冲重放；阶段 0 测不通再做屏幕状态序列化。
- 编辑器：CodeMirror 6（比 Monaco 轻）。
- 打包：electron-builder。
- IPC：手写带类型的 contextBridge，不引入 tRPC。
- 原始字节传输：现有 JSON 行里用 base64，不改分帧方式。
