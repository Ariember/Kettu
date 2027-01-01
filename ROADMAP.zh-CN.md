# 路线图

Oinas 桌面版的开发进度和后续计划。部分功能沿用上游 Kettu，相关链接指向上游 Issue。各版本的实际变更见 [Oinas 发布说明](https://github.com/Ariember/Oinas/releases)。[English](./ROADMAP.md)

## 现在已有

上游 [Kettu v0.1.13](https://github.com/KettuAI/Kettu/releases/tag/v0.1.13) 中：

- 48 个 Agent，Claude Code、Codex、OpenCode、Pi 等，用你自己的安装、账号和设置；暂时不用的可以关掉，会话不会丢；两轮之间可以把会话交给另一个 Agent
- 并行的会话、子 Agent 和从任意回复分出的分叉，由 Kettu 创建和清理的 Git worktree，窗口最多分成九格，侧边栏标出哪个会话在干活、在等你或已做完
- 一键回应授权请求，Agent 的多个问题在一张卡片里回答，计划显示在顶栏，排队消息引导正在进行的一轮，回复选中的段落，以及通知
- Agent 之间的交接，让任务按步骤走、每步一个会话的工作流，以及一个页面看全所有会话和任务的总览
- Diff、Git 状态和 Pull Request，回复里的 GitHub 引用，标签页里的文件面板，每个会话自己的终端，以及 Agent 能操作的内置浏览器
- Artifacts：带版本的网页、文档、幻灯片和画布，Agent 会读的留言，导出成 Word 和 PowerPoint，以及发布到 kettu.page 的页面，可以只有自己能看、凭访问码看或公开
- 会话旁边的移动设备，你和 Agent 都能操作；打开之后的 Computer use
- Routines，带每个账号套餐额度的用量和费用，管理 Skills、MCP 服务器和工作流的 Marketplace，以及什么都能搜的命令面板
- 随处可用：任何浏览器打开 app.kettu.sh 经 Kettu 中继连回电脑，在你自己的网络里不用账号，另一台电脑上的 Kettu，经 SSH 加进来的开发机，全部端到端加密
- iPhone 和 iPad 应用，正在 [TestFlight 公开测试](https://testflight.apple.com/join/zsbFyAPQ)
- 浅色和深色模式，主题，简体中文和英文，以及从应用里发送问题报告
- macOS 版（Apple 芯片和 Intel，经过 Apple 签名和公证），Windows 和 Linux 版（x64 和 Arm），以及用在服务器上的 daemon 和 Docker 镜像

## 接下来

- [ ] 在 MacBook 的刘海里显示每个会话在做什么，并且直接在那里回应（[#2053](https://github.com/KettuAI/Kettu/issues/2053)、[#2059](https://github.com/KettuAI/Kettu/issues/2059)）
- [ ] Antigravity 的协作子 Agent 显示在它的会话下面，它的提问进问题卡片（[#1695](https://github.com/KettuAI/Kettu/issues/1695)、[#1696](https://github.com/KettuAI/Kettu/issues/1696)）
- [ ] 在你的其他设备上看到电脑的更多状态：云服务和 Computer use 是否打开，以及它的诊断信息（[#1584](https://github.com/KettuAI/Kettu/issues/1584)、[#1596](https://github.com/KettuAI/Kettu/issues/1596)、[#1597](https://github.com/KettuAI/Kettu/issues/1597)）

## 正在考虑

有人提了、我们正在权衡的。在 Issue 上点个赞会有帮助：

- [ ] 左右并排的 Diff（[#1916](https://github.com/KettuAI/Kettu/issues/1916)），以及撤销某一轮的文件改动（[#1789](https://github.com/KettuAI/Kettu/issues/1789)）
- [ ] 每一轮回复下面显示这一轮的费用和 token（[#1918](https://github.com/KettuAI/Kettu/issues/1918)）
- [ ] 直接在输入框里把任务交给另一个 Agent（[#2058](https://github.com/KettuAI/Kettu/issues/2058)）
- [ ] 在内置浏览器的页面上做标注交给 Agent（[#1812](https://github.com/KettuAI/Kettu/issues/1812)）
- [ ] 把对话导出成文件（[#1836](https://github.com/KettuAI/Kettu/issues/1836)），往项目里上传文件（[#1838](https://github.com/KettuAI/Kettu/issues/1838)），以及预览 PDF 和 Word 文件（[#1839](https://github.com/KettuAI/Kettu/issues/1839)）
- [ ] 自己设定界面、回复和代码的字体、字重和字号（[#1841](https://github.com/KettuAI/Kettu/issues/1841)）

### `main` 上的原生桌面界面

[Rust 和 GPUI 桌面端](./native/desktop/README.md)统一在 `main` 上开发和发布。执行 `pnpm dev --zh` 即可在独立配置目录里使用[本机智能体](./docs/gpui-desktop.md#local-services)，执行 `pnpm package:gpui` 可打包自带运行时的桌面程序。示例会话和测试主机保持隔离。

- [x] 用 GPUI 实现侧边栏、会话、输入框、分屏、设置和可调宽度的工具面板。通过测试主机验证流式回复、审批、侧聊和历史消息。
- [x] 接入现有 TypeScript 服务。选择本机项目、智能体和模型，发送消息，实时查看工具结果，允许或拒绝操作，取消正在生成的回复。重启后能重新打开已保存的会话并继续工作。
- [x] 在 `--live` 模式下接入[桌面服务](./native/desktop/README.md#desktop-services)。查看用量、保存偏好设置、管理 Kettu 账号、运行终端命令、编辑项目文件，以及查看或提交 Git 变更。
- [ ] 对照工作台参考图微调字体、间距和动效。在 Windows 上比较输入、滚动、输入法和辅助功能的表现。
- [x] 在 Windows 本机会话中使用多标签 WebView2 浏览器，支持智能体操作和手动接管。

#### 对照[上游 0519d4c9b](https://github.com/KettuAI/Kettu/commit/0519d4c9b) 的桌面集成进度

更新于 2027-01-01。桌面端构建与验证专注 Windows（`win32-x64` / `win32-arm64`），同时保留 iOS 设备、WSL 与 SSH 远端支持。

**P0 原生宿主迁移**

- Claude Code 通过 Rust SDK 调用用户安装的 CLI。DeepSeek Harness 与 ZCode 在原生运行时暂无 SDK 支持。
- 新增的 SSH 和 WSL 连接使用 [Rust 工作区守护进程](./native/desktop/README.md#rust-workspace-daemon)，已有主机保留原身份绑定。
- 宿主处理 MCP OAuth、SSE 和流式 HTTP。命令型服务器可按会话、文件夹或整个配置档案共享实例。

宿主已接入会话提醒、项目目录变更、机器人分组、工作流提问、逐请求速度统计、Bot 专属技能与 MCP、外部 Bot 账号、模型公开元数据刷新、全局侧边栏置顶、子会话静默通知，以及完整的 Git/Diff 宿主操作（局部提交、Amend、多提交 cherry-pick/revert 与续跑中止、PR 讨论读写、单条 Diff 改动撤销与还原、提交历史筛选和工作树双向指针安全校验）。Windows 客户端沿用原生工作树、用量统计、搜索和 ZIP64 实现。

- [x] 在回合运行时展示思考量估算和实测生成速度。思考量估算不计入计费用量。
- [x] 使用深浅两套主题预览图表页面，支持按页批注/跳转并将所选页面导出为 SVG 或 Mermaid。
- [x] 完成会话提醒、移动项目、机器人分组、交互式工作流提问、Diff 面板左右分栏与上下处改动步进、Windows 默认系统字体（`Segoe UI`，可切回 `Inter`）、Git 快捷键组与新同步 Windows 设置项（`close-window`、`effort-translated`、`toolbar-pin`、`notifications.subSessions`、`remoteDesktop.shareClipboard`）的原生操作入口。

**桌面集成**

- [x] [文件预览](native/desktop/src/files_live/viewer.rs)。项目文件标签页支持播放和拖动进度，音视频上限为 128 MiB。PDF.js 可逐页渲染不超过 25 MB 的 PDF，包括扫描页。保留原有的波形、文件信息和文本预览。
- [ ] HTML 交互。Windows 已将离线 WebView2 交互卡和文件预览嵌入会话或面板。实机联调还需核对键盘焦点、滚动、尺寸变化和弹层遮挡。
- [ ] 视觉细节。Bot 对话标签支持横向滚动，市场的列表页已收窄。还需在 Windows 下对照中英文、明暗主题和宽窄窗口中的市场、Bot 对话、设置与工作台字体、动画和焦点。

**已有实现，尚待实机人工确认**

- [ ] 扩展市场。技能、MCP 和工作流的安装状态与管理入口、远端目录设置和登录发布仍需实机确认。不适配市场主题和 Bot 头像包。
- [ ] Bot。早期跑过本地渠道配置、记忆、项目和重启流程。逐项目授权、只读限制、两台电脑上同名 Bot 的 `@` 转交、附件传输、失败清理、断线重连和真实渠道双向收发仍需实机确认。
- [ ] 其他服务。云账号登录与同步、SSH 和中继工作区、设备串流与控制、桌面共享、睡眠唤醒、作品导出、Git 子仓库、MCP、工作流和定时任务需在最终版本对接真实环境确认。
- [x] Windows 自动化构建与测试状态。Windows 端已通过 Rust（`native/host-kernel`、`native/desktop` 的 `fmt`/`clippy`/`test`/`build`）、TypeScript（`lint`、`format:check`、`typecheck`、`test:unit`、`test:integration`、`build:services`）及 GPUI 桌面预览回归套件（`preview/verify.mjs` 含提醒、项目迁移、Bot 分组、工作流问答与图表）。视觉矩阵与 NSIS 安装包打包留待发布前验证。

## 以后

- [ ] 原生 Android 应用，排在 iPhone 和 iPad 应用之后
- [ ] 设备经 NAT 穿透直接连到你的电脑（[#1527](https://github.com/KettuAI/Kettu/issues/1527)）
- [ ] 更多 Agent 改用自己的接口而不是 ACP：先是 GitHub Copilot、Cursor、OMP、Muse Code 和 Amp（[#2021](https://github.com/KettuAI/Kettu/issues/2021)），再是 Kilo Code、Qoder 和 Factory Droid（[#2022](https://github.com/KettuAI/Kettu/issues/2022)）

还缺什么？[提一个 Issue](https://github.com/Ariember/Oinas/issues/new/choose)，告诉我们你需要什么。
