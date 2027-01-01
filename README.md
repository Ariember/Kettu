<div align="center">

<h1>Oinas</h1>

<p>
  An independently maintained fork of <a href="https://github.com/KettuAI/Kettu"><b>KettuAI/Kettu</b></a> with a native desktop workbench rewritten in <b>Rust</b> and <a href="https://github.com/zed-industries/gpui"><b>GPUI</b></a>.
</p>

<p>
  <a href="#download--install"><b>Download</b></a> &nbsp;·&nbsp;
  <a href="#rust--gpui-rewrite">Architecture</a> &nbsp;·&nbsp;
  <a href="#supported-agents">Supported Agents</a> &nbsp;·&nbsp;
  <a href="./docs/gpui-desktop.md">Desktop Guide</a> &nbsp;·&nbsp;
  <a href="./README.zh-CN.md">简体中文</a>
</p>

<p>
  <a href="https://github.com/Ariember/Oinas/releases"><img src="https://img.shields.io/github/v/release/Ariember/Oinas?include_prereleases&label=release&style=flat-square&labelColor=27272a&color=fa5615" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/desktop-Rust%20%2B%20GPUI-52525b?style=flat-square&labelColor=27272a" alt="Rust + GPUI">
  <a href="#supported-agents"><img src="https://img.shields.io/badge/agents-48%2B-52525b?style=flat-square&labelColor=27272a" alt="48+ coding agents"></a>
  <a href="./LICENSE"><img src="https://img.shields.io/badge/license-AGPL--3.0-52525b?style=flat-square&labelColor=27272a" alt="AGPL-3.0 License"></a>
</p>

</div>

> **Upstream Notice**
>
> We renamed the **Rust + GPUI** desktop app to **Oinas** to distinguish it from Kettu, the upstream Electron app. We maintain `Ariember/Oinas` independently of [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu), originally created by [`@Amigoer`](https://github.com/Amigoer) and the Kettu community.
>
> Oinas uses a Rust desktop host. We develop and release Oinas on `main`. For official signed Electron builds, documentation and mobile apps, visit [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu) or [kettu.sh](https://www.kettu.sh).

## Rust + GPUI Rewrite

Oinas is a desktop workbench for terminal coding agents — it implements no agent itself, and instead drives your locally installed CLIs (`Claude Code`, `Codex`, `OpenCode`, `Pi`, `Cline`, `DeepSeek Harness`, `ZCode`, and 40+ ACP-compatible harnesses) side by side.

In this fork, the entire desktop UI in [`native/desktop`](./native/desktop) is rewritten in **Rust** using [**GPUI**](https://github.com/zed-industries/gpui), keeping I/O and agent runtime work off the UI thread while preserving compatibility with Kettu's existing host layer:

| Layer                       | Technology  | Responsibility                                                                                                            |
| :-------------------------- | :---------- | :------------------------------------------------------------------------------------------------------------------------ |
| **Native Desktop UI**       | Rust + GPUI | Windowing, sidebar, split panes, composer, streaming Markdown, tool & approval cards, Files, Git, Terminal, and menus     |
| **HTML previews**           | WebView     | Windows embeds WebView2. macOS and Linux open offline previews in separate WebKit windows.                                |
| **Local host**              | Rust        | Local agent protocols, built-in tools, sessions, projects, terminals and background work                                  |
| **Desktop runtime**         | Native      | The default package includes native helpers. Agent CLIs and external MCP servers can have their own runtime requirements. |
| **Reused Kettu Host Layer** | TypeScript  | Agent protocols (`agent-host`), PTY terminals (`terminal-host`), devices, and remote                                      |

### Measured Footprint & Speed (Windows x64)

Compared with the upstream Electron desktop on the same Windows 11 x64 machine (see [`docs/desktop-performance.md`](./docs/desktop-performance.md) and [`docs/desktop-performance.csv`](./docs/desktop-performance.csv) for full methodology and caveats):

| Metric (Windows x64)                     | Upstream Electron | Rust / GPUI | Change |
| :--------------------------------------- | ----------------: | ----------: | -----: |
| Unpacked package size (MiB)              |            545.64 |      166.18 | -69.5% |
| ZIP archive size (MiB)                   |            207.18 |       55.02 | -73.4% |
| Private working set, repeat launch (MiB) |             506.6 |       176.5 | -65.2% |
| Open 1,002-entry conversation (ms)       |             599.8 |        44.0 | -92.7% |
| Running processes                        |                 6 |           3 | -50.0% |

_Benchmarks measure local UI and service startup only (excluding model inference, network latency, GPU memory, and the embedded side browser)._

## Highlights & Scope

- **Multi-agent workbench**: Run local coding agents side by side across split panes with automatic Git worktrees, context hand-offs, forks, rewind/undo, side questions (`/btw`), and mid-turn steering.
- **Inline approvals & structured cards**: Review syntax-highlighted diffs, tool actions, multi-step questions, URL authorization cards, and declarative GenUI inline. In local `--live` sessions, open HTML GenUI cards on demand in an isolated offline WebView.
- **Integrated project & session panels**: Multi-tab **Files** editor, **Git** status/diffs/PR creation, per-session **Terminal** (side panel or bottom dock), **Overview**, **Tasks**, **Board**, **Swarm**, **Artifacts** & **Deck**, **Routines**, **Workflows**, **Marketplace** (skills, MCP servers, workflows), **Bots**, local **Devices**, **Usage**, **Themes**, and **Settings**.
- **Local-first & explicit remote access**: Everything on your own machine and LAN works without an account. Outbound remote hosts, file browsing, Remote Desktop viewer/sharing, and inbound mobile pairing remain off until explicitly enabled and confirmed.

### Key Differences from Upstream

- **Built-in browser** — Open **Browser** in a local Windows chat’s side panel to preview an HTTP or HTTPS page. Share it with the agent, take over or hand it back. Ordinary web links still open in your system browser.
- **Isolated profiles** — The installed app and `pnpm dev` can run side by side with separate sessions and settings. Both leave upstream Kettu data untouched.
- **Independent standalone packaging**: Packaged builds default to `--local` (waiting on the welcome screen until you confirm connecting to this computer) and ship without code signing.

<a id="download--install"></a>

## Download & Install

### Desktop Installers

Check [**Releases**](https://github.com/Ariember/Oinas/releases) for the installers included in each release. Choose the file for your system and processor. Releases from before the rename still use the `Kettu-` filename prefix.

- **Windows** — Run `Oinas-<version>-<arch>-setup.exe` for x64 or ARM64.
- **macOS** — Open `Oinas-<version>-<arch>.dmg` and drag Oinas to Applications. Use `arm64` for Apple silicon or `x64` for Intel.
- **Linux** — Install `Oinas-<version>-<arch>.deb` on a compatible Debian-based system. Use `amd64` for x64 or `arm64` for ARM64.

Launch Oinas, choose your language, and confirm **Connect to this computer**. Install Git, a shell, and your preferred coding agent CLIs and sign in to the agents.

_These independent builds have unsigned Windows and Linux installers. The macOS app is ad-hoc signed and has not been notarized by Apple._

### Build from Source

Install Node.js 22.13+, pnpm 10, and the [Rust toolchain & native prerequisites](./native/desktop/README.md#run), then run from the repository root:

```sh
pnpm install --frozen-lockfile
pnpm dev
```

The [default desktop package](./native/desktop/README.md#package-the-desktop) runs without a Node host. Some SDKs and advanced automation or connection features require the optional compatibility build. Install the [Rust workspace daemon](./native/desktop/README.md#rust-workspace-daemon) before adding an SSH host or WSL distribution. Source builds use Node and pnpm. The Windows development launcher uses PowerShell 7. External MCP servers and agent CLIs have their own runtime requirements.

```sh
pnpm package:gpui
```

See [`native/desktop/README.md`](./native/desktop/README.md) for launch flags (`--demo`, `--test-host`, `--live`, `--local`) and verification suites, [`docs/gpui-desktop.md`](./docs/gpui-desktop.md) for desktop architecture and services, and [`CONTRIBUTING.md`](./CONTRIBUTING.md#desktop-releases) for build and release instructions.

<a id="supported-agents"></a>

## Supported Agents

The Rust desktop runs **Claude Code** through the [Rust SDK](https://github.com/Ariember/claude-agent-sdk-rs) and your installed Claude CLI. It also supports Codex, OpenCode, Pi, Cline and other ACP clients. **DeepSeek Harness and ZCode have no native SDK support yet.** Their existing integrations remain available in the compatibility build.

<details>
<summary><b>View supported agents</b></summary>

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

## Documentation

- [GPUI Desktop Architecture & Services](./docs/gpui-desktop.md)
- [Windows Performance Benchmark](./docs/desktop-performance.md)
- [Native Desktop Run, Test & Packaging Guide](./native/desktop/README.md)
- [Contributing & Release Guide](./CONTRIBUTING.md) ([简体中文](./CONTRIBUTING.zh-CN.md))
- [Roadmap](./ROADMAP.md) ([简体中文](./ROADMAP.zh-CN.md))
- [Security Policy](./SECURITY.md)

## Upstream Ecosystem

For official signed desktop releases, mobile clients, and companion projects maintained by upstream KettuAI:

| Repository                                                    | Description                                                                      |
| :------------------------------------------------------------ | :------------------------------------------------------------------------------- |
| [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu)         | Official upstream desktop workbench (Electron) and headless daemon               |
| [**KettuAI/ios**](https://github.com/KettuAI/ios)             | Native SwiftUI app for iPhone and iPad (iOS 18+)                                 |
| [**KettuAI/android**](https://github.com/KettuAI/android)     | Native Kotlin & Jetpack Compose app for Android (Android 8.0+)                   |
| [**KettuAI/harmonyos**](https://github.com/KettuAI/harmonyos) | Community-driven native ArkTS & ArkUI app for HarmonyOS NEXT (API 23+)           |
| [**KettuAI/relay**](https://github.com/KettuAI/relay)         | Lightweight Go self-hosted relay server (`kettu-relay`) for E2E encrypted remote |
| [**KettuAI/workflows**](https://github.com/KettuAI/workflows) | Official multi-agent workflow definitions for the Kettu Marketplace              |
| [**KettuAI/themes**](https://github.com/KettuAI/themes)       | Community and official color themes catalog                                      |

## License & Attribution

- **Upstream credit**: Derived from [**KettuAI/Kettu**](https://github.com/KettuAI/Kettu), originally authored by `@Amigoer` and contributors.
- **Source license**: Licensed under [AGPL-3.0](./LICENSE) with the affectUI additional permission in [LICENSE-EXCEPTION](./LICENSE-EXCEPTION). Third-party font, icon, and asset notices are preserved in [`native/desktop/assets/LICENSES.txt`](./native/desktop/assets/LICENSES.txt).
- **Trademarks**: The Kettu name, logo, and official brand assets belong to KettuAI and are not covered by the source license. Independent builds from this fork are unofficial and not affiliated with or endorsed by KettuAI.
