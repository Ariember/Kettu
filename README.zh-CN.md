<div align="center">

<h1>Oinas</h1>

<p>
  基于上游 <a href="https://github.com/KettuAI/Kettu"><b>KettuAI/Kettu</b></a> 独立维护的分支版本，使用 <b>Rust</b> 与 <a href="https://github.com/zed-industries/gpui"><b>GPUI</b></a> 重构原生桌面端工作台。
</p>

<p>
  <a href="#下载与安装"><b>立即下载</b></a> &nbsp;·&nbsp;
  <a href="#rust--gpui-重构说明">重构与架构</a> &nbsp;·&nbsp;
  <a href="#支持的-agent">支持的 Agent</a> &nbsp;·&nbsp;
  <a href="./docs/gpui-desktop.md">桌面端文档</a> &nbsp;·&nbsp;
  <a href="./README.md">English</a>
</p>

<p>
  <a href="https://github.com/Ariember/Oinas/releases"><img src="https://img.shields.io/github/v/release/Ariember/Oinas?include_prereleases&label=%E7%89%88%E6%9C%AC&style=flat-square&labelColor=27272a&color=fa5615" alt="最新版本"></a>
  <img src="https://img.shields.io/badge/%E6%A1%8C%E9%9D%A2%E7%AB%AF-Rust%20%2B%20GPUI-52525b?style=flat-square&labelColor=27272a" alt="Rust + GPUI">
  <a href="#支持的-agent"><img src="https://img.shields.io/badge/Agent-48%2B-52525b?style=flat-square&labelColor=27272a" alt="支持 48+ 款 Agent"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-AGPL--3.0-52525b?style=flat-square&labelColor=27272a" alt="AGPL-3.0 许可证"></a>
</p>

</div>

> **上游声明**
>
> 为与上游 Kettu 的 Electron 桌面版区分，我们将 **Rust + GPUI** 版更名为 **Oinas**。本仓库（`Ariember/Oinas`）独立维护，源自 [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu)，感谢原作者 [`@Amigoer`](https://github.com/Amigoer) 和 Kettu 社区。
>
> Oinas 的桌面宿主使用 Rust，开发和发布均在 `main` 分支进行。如需上游官方签名的 Electron 安装包、文档或移动端应用，请访问 [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu) 或 [kettu.sh](https://www.kettu.sh/zh-CN/)。

## Rust + GPUI 重构说明

Oinas 是面向终端编码 Agent 的桌面工作台——它本身不实现任何 Agent，而是统一调度你本机已安装的 CLI（`Claude Code`、`Codex`、`OpenCode`、`Pi`、`Cline`、`DeepSeek Harness`、`ZCode` 以及 40 余款兼容 ACP 协议的编码 Agent）并排协作。

在本项目中，[`native/desktop`](./native/desktop) 下的桌面界面完全使用 **Rust** 与 [**GPUI**](https://github.com/zed-industries/gpui) 重写，将 I/O 与 Agent 运行时隔离在 UI 线程之外，同时保持对 Kettu 现有后端服务协议的兼容：

| 层级                 | 技术栈      | 职责                                                                                              |
| :------------------- | :---------- | :------------------------------------------------------------------------------------------------ |
| **原生桌面界面**     | Rust + GPUI | 窗口渲染、侧边栏、分屏、输入框、流式 Markdown、工具与审批卡片、文件编辑、Git 视图、内置终端与菜单 |
| **HTML 预览**        | WebView     | Windows 内嵌 WebView2，macOS 和 Linux 在独立的 WebKit 窗口中打开离线预览。                        |
| **本地宿主**         | Rust        | 处理本机智能体协议、内置工具、会话、项目、终端及后台任务。                                        |
| **桌面运行环境**     | 原生        | 默认包包含原生辅助程序。智能体 CLI 和外部 MCP 服务可能有各自的运行环境要求。                      |
| **复用的宿主服务层** | TypeScript  | Agent 协议驱动（`agent-host`）、PTY 终端（`terminal-host`）、设备与远程                           |

### 实测体积与性能对比（Windows x64）

在同一台 Windows 11 x64 机器上与原版 Electron 桌面端进行的成对实测结果（完整测试方法、原始数据与适用边界见 [`docs/desktop-performance.md`](./docs/desktop-performance.md) 与 [`docs/desktop-performance.csv`](./docs/desktop-performance.csv)）：

| 指标（Windows x64）             | 上游 Electron | Rust / GPUI |   变化 |
| :------------------------------ | ------------: | ----------: | -----: |
| 解压后目录体积（MiB）           |        545.64 |      166.18 | -69.5% |
| ZIP 压缩包体积（MiB）           |        207.18 |       55.02 | -73.4% |
| 重复启动私有工作集内存（MiB）   |         506.6 |       176.5 | -65.2% |
| 打开 1,002 条历史消息耗时（ms） |         599.8 |        44.0 | -92.7% |
| 运行进程数                      |             6 |           3 | -50.0% |

_说明：上述数据仅衡量本地界面与服务启动表现，不包含模型推理、网络延迟、显存占用及内置侧边浏览器。_

## 核心特性与范围

- **多 Agent 并排工作台**：直接复用本机已登录的 Agent CLI 与自定义模型服务商；支持多分屏、自动 Git Worktree 隔离、跨 Agent 交接、分叉（Fork）、回退撤销、旁路提问（`/btw`）与运行中插话。
- **内联审批与结构化交互**：改动前审阅语法高亮 Diff、工具操作、多步提问、URL 授权卡片与声明式 GenUI 卡片。本机 `--live` 会话支持按需在隔离的离线 WebView 中打开 HTML GenUI 卡片。
- **一体化项目与会话面板**：多标签 **Files** 编辑器、**Git** 状态/Diff/PR 创建、每会话 **Terminal**（侧边栏或底部停靠）、**Overview**、**Tasks**、**Board**、**Swarm**、**Artifacts** 与 **Deck**、**Routines**、**Workflows**、**Marketplace**（Skills、MCP 服务器、工作流）、**Bots**、本地 **Devices**、**Usage**、主题管理与 **Settings**。
- **本地优先与显式远程连接**：本机与局域网功能无需账号即可使用；连接远程主机、远程文件浏览、远程桌面查看/共享以及入站移动配对默认关闭，仅在用户主动确认后启用。

### 与上游版本的主要差异

- **内置浏览器** — 在 Windows 本机会话的侧边面板打开「浏览器」，即可预览 HTTP 或 HTTPS 网页。你可以将页面共享给智能体，随时接管或交还。普通网页链接仍在系统浏览器中打开。
- **独立配置目录** — 安装版和 `pnpm dev` 可以同时运行，各自保存会话和设置，均不会覆盖或迁移上游 Kettu 的本地数据。
- **独立构建打包**：打包版本默认以 `--local` 模式启动（在欢迎页等待用户确认连接到本机），且不附带代码签名。

<a id="下载与安装"></a>

## 下载与安装

### 下载桌面安装包

前往 [**Releases**](https://github.com/Ariember/Oinas/releases) 查看各版本提供的安装包，按系统和处理器架构选择文件。更名前的版本仍使用 `Kettu-` 文件名前缀。

- **Windows** — 运行 x64 或 ARM64 对应的 `Oinas-<version>-<arch>-setup.exe`。
- **macOS** — 打开 `Oinas-<version>-<arch>.dmg`，将 Oinas 拖到「应用程序」。Apple 芯片选 `arm64`，Intel 芯片选 `x64`。
- **Linux** — 在兼容的 Debian 系发行版上安装 `Oinas-<version>-<arch>.deb`。x64 选 `amd64`，ARM64 选 `arm64`。

启动 Oinas，选择界面语言并确认 **连接到此电脑**。确保本机已安装 Git、Shell 和需要使用的编码 Agent CLI，并完成各自登录。

_本仓库独立构建的 Windows 和 Linux 安装包未经签名。macOS 应用使用临时签名，未经 Apple 公证。_

### 从源码运行与打包

请先安装 Node.js 22.13+、pnpm 10 以及 [Rust 工具链与原生构建依赖](./native/desktop/README.md#run)，在仓库根目录执行：

```sh
pnpm install --frozen-lockfile
pnpm dev --zh
```

[默认桌面包](./native/desktop/README.md#package-the-desktop) 无需 Node 宿主即可运行。部分 SDK、高级自动化和连接功能仍需可选的兼容构建。添加 SSH 主机或 WSL 发行版前，请先在目标环境安装 [Rust 工作区守护进程](./native/desktop/README.md#rust-workspace-daemon)。源码构建使用 Node 和 pnpm，Windows 开发启动器使用 PowerShell 7。外部 MCP 服务和智能体 CLI 有各自的运行环境要求。

```sh
pnpm package:gpui
```

更多启动参数（`--demo`、`--test-host`、`--live`、`--local`）与验证方式见 [`native/desktop/README.md`](./native/desktop/README.md)，桌面架构与服务细节见 [`docs/gpui-desktop.md`](./docs/gpui-desktop.md)，开发与发版流程见 [`CONTRIBUTING.zh-CN.md`](./CONTRIBUTING.zh-CN.md#发布桌面版)。

<a id="支持的-agent"></a>

## 支持的 Agent

Rust 桌面端通过 [Rust SDK](https://github.com/Ariember/claude-agent-sdk-rs) 调用你安装的 **Claude Code** CLI，也支持 Codex、OpenCode、Pi、Cline 和其他 ACP 客户端。**DeepSeek Harness 与 ZCode 在原生运行时暂无 SDK 支持**，兼容版保留现有集成。

<details>
<summary><b>查看支持的 Agent 列表</b></summary>

<br>

|                                                                     |                                                                             |                                                           |                                                                                     |
| :------------------------------------------------------------------ | :-------------------------------------------------------------------------- | :-------------------------------------------------------- | :---------------------------------------------------------------------------------- |
| [Claude Code](https://github.com/anthropics/claude-code)            | [Codex](https://github.com/openai/codex)                                    | [OpenCode](https://opencode.ai)                           | [Pi](https://pi.dev)                                                                |
| [DeepSeek Harness](https://github.com/deepseek-ai/deepseek-harness) | [ZCode](https://github.com/zai-org/ZCode)                                   | [Cline](https://cline.bot/cli)                            | [Google Antigravity](https://antigravity.google)                                    |
| [Cursor](https://cursor.com/docs/cli/acp)                           | [Gemini CLI](https://github.com/google-gemini/gemini-cli)                   | [GitHub Copilot](https://github.com/github/copilot-cli)   | [Amp](https://ampcode.com)                                                          |
| [Kimi Code CLI](https://moonshotai.github.io/kimi-cli/)             | [Qwen Code](https://github.com/QwenLM/qwen-code)                            | [Grok](https://x.ai/cli)                                  | [MiniMax Code](https://agent.minimax.io)                                            |
| [GLM Agent](https://github.com/stefandevo/glm-acp-agent)            | [Qoder CLI](https://qoder.com)                                              | [Qoder CN](https://qoder.cn)                              | [Codebuddy Code](https://www.codebuddy.cn/cli/)                                     |
| [Factory Droid](https://factory.ai/product/cli)                     | [Devin](https://docs.devin.ai/cli)                                          | [Auggie CLI](https://github.com/augmentcode/auggie)       | [Kilo Code](https://kilo.ai)                                                        |
| [goose](https://block.github.io/goose/)                             | [Junie](https://junie.jetbrains.com)                                        | [Mistral Vibe](https://github.com/mistralai/mistral-vibe) | [Cortex Code](https://docs.snowflake.com/en/user-guide/cortex-code/cortex-code-cli) |
| [OMP (Oh My Pi)](https://omp.sh)                                    | [Hermes Agent](https://hermes-agent.nousresearch.com)                       | [Muse Code](https://dev.meta.ai)                          | [Bob](https://bob.ibm.com)                                                          |
| [fast-agent](https://fast-agent.ai)                                 | [DeepAgents](https://docs.langchain.com/oss/javascript/deepagents/overview) | [Minion Code](https://github.com/femto/minion-code)       | [Autohand Code](https://www.autohand.ai/cli/)                                       |
| [CodeWhale](https://codewhale.net)                                  | [Corust Agent](https://corust.ai)                                           | [crow-cli](https://github.com/crow-cli/crow-cli)          | [DimCode](https://dimagent.cn/)                                                     |
| [Dirac](https://dirac.run)                                          | [Harn](https://harnlang.com)                                                | [Kimchi](https://kimchi.dev)                              | [Nova](https://www.compassap.ai/portfolio/nova.html)                                |
| [Poolside](https://poolside.ai)                                     | [siGit Code](https://github.com/getsigit/sigit)                             | [Stakpak](https://stakpak.dev)                            | [VT Code](https://github.com/vinhnx/VTCode)                                         |

</details>

## 相关文档

- [GPUI 桌面端架构与服务说明](./docs/gpui-desktop.md)
- [Windows 性能对比基准](./docs/desktop-performance.md)
- [原生桌面端运行、测试与打包指南](./native/desktop/README.md)
- [开发与发版指南](./CONTRIBUTING.zh-CN.md)（[English](./CONTRIBUTING.md)）
- [路线图](./ROADMAP.zh-CN.md)（[English](./ROADMAP.md)）
- [安全策略](./SECURITY.md)

## 上游生态

如需上游 KettuAI 官方签名的桌面版、移动端应用及配套开源项目，请参阅：

| 仓库                                                          | 说明                                                            |
| :------------------------------------------------------------ | :-------------------------------------------------------------- |
| [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu)         | 官方上游桌面工作台（Electron 版）与无头 Daemon                  |
| [**KettuAI/ios**](https://github.com/KettuAI/ios)             | 原生 SwiftUI iPhone & iPad 应用（iOS 18+）                      |
| [**KettuAI/android**](https://github.com/KettuAI/android)     | 原生 Kotlin & Jetpack Compose Android 应用（Android 8.0+）      |
| [**KettuAI/harmonyos**](https://github.com/KettuAI/harmonyos) | 社区共建原生 ArkTS & ArkUI 应用（HarmonyOS NEXT，API 23+）      |
| [**KettuAI/relay**](https://github.com/KettuAI/relay)         | 轻量级 Go 自建中继服务（`kettu-relay`），用于端到端加密远程连接 |
| [**KettuAI/workflows**](https://github.com/KettuAI/workflows) | 发布于 Kettu Marketplace 的官方多 Agent 工作流模板              |
| [**KettuAI/themes**](https://github.com/KettuAI/themes)       | 官方与社区配色主题库                                            |

## 许可证与版权声明

- **上游致谢**：本项目衍生自 [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu)，感谢原作者 `@Amigoer` 及社区贡献者。
- **开源许可**：采用 [AGPL-3.0](./LICENSE) 开源许可（含 [LICENSE-EXCEPTION](./LICENSE-EXCEPTION) 中的 affectUI 附加授权说明）。随桌面端打包的字体、图标与第三方素材许可声明保留于 [`native/desktop/assets/LICENSES.txt`](./native/desktop/assets/LICENSES.txt)。
- **商标声明**：Kettu 名称、Logo 与官方品牌资产归 KettuAI 所有，不包含在源码许可授权范围内。本仓库独立构建的版本为非官方发行版，与 KettuAI 无从属或背书关系。
