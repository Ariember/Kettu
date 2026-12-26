# Roadmap

What Kettu has and what comes next. Releases have no fixed dates: a feature ships as soon as it is done, and smaller fixes with the next release, so the order here is firmer than the timing. Each item links to its issue, where you can follow it or tell us what you need; the [release notes](https://github.com/KettuAI/Kettu/releases) list everything that shipped, fixes included. [简体中文](./ROADMAP.zh-CN.md)

## Available now

In [v0.1.13](https://github.com/KettuAI/Kettu/releases/tag/v0.1.13):

- 48 agents, Claude Code, Codex, OpenCode, Pi and more, with your own installs, accounts and settings, each turned off without losing its sessions, and a session handed to another agent between turns
- Parallel sessions, subagents and forks from any reply, Git worktrees Kettu creates and cleans up, and up to nine panes, with the sidebar showing which session is working, waiting for you or done
- Permission requests answered with one key, an agent's questions in one card, its plan in the top bar, a queue to steer a running turn, replies to a selected passage, and notifications
- Hand-offs from one agent to another, Workflows that run a task through steps with a session for each, and an Overview of every session and task
- Diffs, Git status and pull requests, GitHub references in replies, the Files pane in tabs, a terminal for each session, and a built-in browser that agents can drive
- Artifacts: pages, documents, slides and canvases with their versions, comments the agent reads, exports to Word and PowerPoint, and pages published to kettu.page, private, behind an access code or public
- Mobile devices beside the session, for you and the agent, and computer use once you turn it on
- Routines, usage and cost with each account's plan limits, the Marketplace for plugins, skills, MCP servers and workflows, and one command palette for everything
- Your sessions everywhere: any browser at app.kettu.sh through the Kettu relay, your own network without an account, another computer's Kettu, and development machines added over SSH, all end-to-end encrypted
- The iPhone and iPad app, in [public beta on TestFlight](https://testflight.apple.com/join/zsbFyAPQ)
- Light and dark modes, themes, English and Simplified Chinese, and problem reports sent from the app
- Builds for macOS on Apple silicon and Intel, signed and notarized by Apple, and for Windows and Linux on x64 and Arm, plus a daemon and a Docker image for servers

## Next

- [ ] What every session is doing, shown in the MacBook's notch and answered there ([#2053](https://github.com/KettuAI/Kettu/issues/2053), [#2059](https://github.com/KettuAI/Kettu/issues/2059))
- [ ] Antigravity's teamwork sub-agents under their session, and its questions in the question card ([#1695](https://github.com/KettuAI/Kettu/issues/1695), [#1696](https://github.com/KettuAI/Kettu/issues/1696))
- [ ] More of a computer's state on your other devices: whether its cloud and computer use are on, and its diagnostics ([#1584](https://github.com/KettuAI/Kettu/issues/1584), [#1596](https://github.com/KettuAI/Kettu/issues/1596), [#1597](https://github.com/KettuAI/Kettu/issues/1597))

## Being considered

Asked for and being weighed. A thumbs-up on the issue helps:

- [ ] Side-by-side diffs ([#1916](https://github.com/KettuAI/Kettu/issues/1916)), and undoing the file changes of one turn ([#1789](https://github.com/KettuAI/Kettu/issues/1789))
- [ ] Each turn's cost and tokens under its reply ([#1918](https://github.com/KettuAI/Kettu/issues/1918))
- [ ] Handing a task to another agent straight from the composer ([#2058](https://github.com/KettuAI/Kettu/issues/2058))
- [ ] Marking up a page in the built-in browser for the agent ([#1812](https://github.com/KettuAI/Kettu/issues/1812))
- [ ] Exporting a conversation to a file ([#1836](https://github.com/KettuAI/Kettu/issues/1836)), uploading files into a project ([#1838](https://github.com/KettuAI/Kettu/issues/1838)) and previewing PDF and Word files ([#1839](https://github.com/KettuAI/Kettu/issues/1839))
- [ ] Your own font, weight and size for the interface, replies and code ([#1841](https://github.com/KettuAI/Kettu/issues/1841))

### Native desktop interface on `main`

The [GPUI desktop](./native/desktop/README.md) is developed and released directly on `main`. Start `pnpm dev` for [local agents](./docs/gpui-desktop.md#local-services) in a separate persistent profile. `pnpm package:gpui` bundles the runtime. Sample sessions and the test host stay isolated.

- [x] Build the native sidebar, conversation, composer, split panes, settings and resizable tool panel. Exercise streaming, approvals, side chat and history with the test host.
- [x] Connect the existing TypeScript services. Choose a local project, agent and model, send a prompt, see live tool results, approve or deny actions and cancel a turn. Reopen the saved session after a restart and continue working.
- [x] Connect [desktop services](./native/desktop/README.md#desktop-services) in `--live`. Check usage, save preferences, manage the Kettu account, run a terminal, edit project files and review or commit Git changes.
- [ ] Refine typography, spacing and motion against the workbench references. Compare typing, scrolling, input methods and accessibility on Windows.
- [ ] Side browser remains out of scope for the native Windows desktop.

#### Desktop integration with [upstream 0519d4c9b](https://github.com/KettuAI/Kettu/commit/0519d4c9b)

Updated 2026-12-25. Desktop builds and checks target Windows (`win32-x64` / `win32-arm64`), while keeping iOS device, WSL and SSH remote support.

The host includes session reminders, project folder changes, bot groups, workflow questions, per-request speed measurements, Bot-owned skills/MCP, external bot accounts, daily model maker-facts, global sidebar pins, quiet sub-session notifications, and the expanded Git/Diff host operations (partial commits, amend, cherry-pick/revert with sequencer recovery, PR discussions, single-change revert/undo, graph search filtering, and mutual worktree link verification). The Windows client uses the native worktree, usage, search and ZIP64 implementations.

- [x] Show thinking estimates and measured generation speed while a turn runs. Keep estimates out of billed usage.
- [x] Preview diagram pages in both themes, support page-scoped comments/jumps and export the selected page to SVG or Mermaid.
- [x] Complete the native controls for reminders, moving projects, bot groups, interactive workflow questions, side-by-side Diff preview with change stepping, Windows system UI font default (`Segoe UI`, with `Inter` selectable), Git shortcut customization, and synced Windows settings (`close-window`, `effort-translated`, `plugin-kinds`, `toolbar-pin`, `notifications.subSessions`, `remoteDesktop.shareClipboard`).

**Desktop integration**

- [x] [Plugin system](native/desktop/preview/live-plugin-system.ts). Windows uses its native worker for global shortcuts and notification actions.
- [x] [Files](native/desktop/src/files_live/viewer.rs). Project tabs can play and seek through supported audio and video up to 128 MiB. PDF.js renders individual pages, including scans, for PDFs up to 25 MB. The existing waveform, metadata and text previews remain available.
- [ ] HTML surfaces. Windows embeds offline WebView2 interactive cards, custom plugin pages and file viewers in the conversation or panel. Verify keyboard focus, scrolling, resizing and overlays in live sessions. The side browser stays out of scope.
- [ ] Visual details. Bot chat tabs scroll horizontally and the Marketplace uses narrower list pages. Compare fonts, motion and focus in the Marketplace, Bot conversations, settings and the workbench in both languages, themes and window sizes on Windows.

**Implemented paths that still need manual live confirmation**

- [ ] Marketplace. Earlier isolated runs exercised public downloads, installation, execution, disabling, removal and restart. Confirm final installed-state and management links for skills, MCP servers and workflows, remote catalog settings, plugin upgrades and signed-in publishing. Marketplace themes and Bot avatar packs are out of scope.
- [ ] Bots. Local channel setup, memory, projects and restart were exercised earlier. Confirm project-by-project grants and read-level selection, cross-host same-name `@` targets, attachment transfer, failed-transfer cleanup, reconnects and real channel delivery.
- [ ] Other services. Confirm cloud login and sync, SSH and relay workspaces, device streaming and control, desktop sharing, sleep and resume, artifact export, Git sub-repositories, MCP, workflows and routines against live endpoints on the final build.
- [x] Automated Windows build & test status. Windows CI checks pass across Rust (`native/host-kernel`, `native/desktop` `fmt`/`clippy`/`test`/`build`), TypeScript (`lint`, `format:check`, `typecheck`, `test:unit`, `test:integration`, `build:services`) and the GPUI desktop preview verification suites (`preview/verify.mjs` plus reminders, folder changes, bot groups, workflow questions and diagrams). Visual matrix and NSIS installer packaging checks remain for release verification.

## Later

- [ ] A native Android app, after the iPhone and iPad app
- [ ] Devices connecting to your computers directly through NAT traversal ([#1527](https://github.com/KettuAI/Kettu/issues/1527))
- [ ] More agents on their own interfaces instead of ACP: GitHub Copilot, Cursor, OMP, Muse Code and Amp ([#2021](https://github.com/KettuAI/Kettu/issues/2021)), then Kilo Code, Qoder and Factory Droid ([#2022](https://github.com/KettuAI/Kettu/issues/2022))

Missing something? [Open an issue](https://github.com/KettuAI/Kettu/issues/new/choose) and tell us what you need.
