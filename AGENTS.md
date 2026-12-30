# AGENTS.md

Guidance for coding agents working in this repository. `CLAUDE.md` imports this file, so edit this one and keep a single source of truth.

## Project

This repository is an independently maintained fork of Kettu. The project owner sets priorities, approves changes and chooses branches here. The upstream issue, approval, CLA, release and pull request workflows in the contributing guides apply only when contributing upstream. Preserve the licenses, notices and attribution of the code, fonts and artwork.

Choose branches for development, commits and releases according to each task's requirements. Check the current branch and `git status --short` before editing, preserve existing work and review the diff before handing it back.

Oinas is a workbench for terminal coding agents. The [native desktop](./native/desktop) uses Rust and GPUI. See [README.md](./README.md), [ROADMAP.md](./ROADMAP.md) and [the desktop guide](./docs/gpui-desktop.md).

### Native desktop work

- Draw the desktop UI in GPUI. Use the shared theme tokens, translations and workbench images as visual references.
- Reuse the existing TypeScript services and their host contract. The side browser remains out of scope for the native desktop.
- Keep the demo and `--test-host` isolated. Real service access must be explicit. Let the host own credentials and persisted sessions, surface connection failures and never substitute a simulated answer for a failed request.
- Keep I/O and expensive parsing off the UI thread. Virtualize long lists, preserve scroll anchors across updates and respect native input methods, keyboard focus and accessibility preferences.

Oinas is only a GUI: it implements no agent. It drives Claude Code through the Claude Agent SDK, Codex through `codex app-server`, DeepSeek Harness through its SDK interface, Pi through its RPC mode, OpenCode through its own server and Cline through Cline's SDK, the last two with the Agent Client Protocol (ACP) as their fallback, and every other agent over ACP.

## Engineering rules

### Performance

- Never block the UI or host event loop: no synchronous file system, child process or network calls there. Move heavy work off the UI thread.
- Stream agent output incrementally and virtualize long lists of sessions, transcripts and diffs.
- Never animate properties that trigger layout, except disclosures. Prefer `transform` and `opacity`, and hold the display's frame rate (60 Hz, or 120 Hz on ProMotion displays).
- Keep startup fast: load heavy modules (syntax highlighting, diff engines, terminals) lazily with dynamic `import()`.
- Measure before and after with a profiler. An optimization without a measurement is a guess.

### Interface

- Design every state: loading (`Skeleton`), empty (`Empty`), error, and hover, focus, active and disabled.
- Check affected screens in both light and dark themes, at small and large window sizes.
- Use the desktop theme roles in `native/desktop/assets/tokens.css` and the shared GPUI theme. Honor reduced motion.
- Desktop builds target Windows (while keeping iOS device support, WSL and SSH remote hosts). Respect Windows conventions: native window controls, `Ctrl` shortcuts and Windows DPI scaling.

### Reusing code from other projects

- Check the license first. Code under MIT, BSD, ISC or Apache-2.0 may be adapted: keep its copyright and license notice, and add a one-line comment with the source URL.
- Check compatibility with this project's [license](./LICENSE) and [additional permission for affectUI](./LICENSE-EXCEPTION). Resolve any licensing questions with the local project owner. Use third-party material only when its terms permit that use.
- When a maintained package already does the job, prefer depending on it over copying it, subject to the dependency rules below.

## Tech stack

The native desktop crate pins its Rust toolchain and GPUI versions in `native/desktop`. Use `pnpm dev` for a local agent session. See [native/desktop/README.md](./native/desktop/README.md) for isolated test scenes and visual checks.

The Node.js services use Vite 8, strict TypeScript 6, Vitest and pnpm 10. The desktop asset compiler uses Hugeicons and the fonts from `@fontsource-variable`. Keep artwork and license notices together in `native/desktop/assets`.

Plugins' scripts run in the plugin host on QuickJS compiled to WebAssembly (`quickjs-emscripten-core` with `@jitl/quickjs-wasmfile-release-sync`), one instance per plugin. A script reaches only the host functions listed in `src/plugin-host/host-functions.ts` and `src/agent-host/plugin-runtime/functions.ts`; nothing else of the host is passed in, and every value crosses as JSON.

Computer use runs Cua Driver's `cua-driver` program (MIT) as a child of the agent host, in its direct MCP mode with its usage reports and update checks off. It is no npm dependency: `tools/install/cua-driver.mjs` fetches the pinned release for the target into `resources/cua-driver/`, checked by SHA-256, and the app ships it in its resources.

Claude Code's `@anthropic-ai/claude-agent-sdk` is never a dependency: Oinas installs it into its data folder on first use and loads it at runtime, because the SDK's license grants no right to redistribute it. Codex's `@openai/codex` is not one either: Oinas runs the user's own `codex`. The repository holds only its own types for the parts of the SDK it uses, and lint rejects a value import of the package.

Cline's `@cline/sdk` is no dependency either: the `cline` package Oinas installs into its data folder brings it, and a process of Oinas's own (`src/agent-host/cline/cline-host.ts`) loads it from there, so the SDK always has its CLI's version. It is Cline's preferred interface: a version outside the range the catalog takes it on that the harness compatibility manifest does not let through, one the manifest holds back, or a start over it that fails, runs `cline --acp` instead.

## Architecture

| Path                                 | Responsibility                                                           |
| ------------------------------------ | ------------------------------------------------------------------------ |
| `native/desktop/src`                 | GPUI window, workbench and native input                                  |
| `native/desktop/preview`             | Isolated test scenes, local service adapter and worker builds            |
| `src/host-services`                  | Account, settings, SSH, synchronization and other reusable host services |
| `src/agent-host`                     | Agents, sessions, projects and Git                                       |
| `src/terminal-host`                  | Local shells through the Rust PTY                                        |
| `src/plugin-host`                    | Plugins in isolated QuickJS engines                                      |
| `src/device-host`, `src/remote-host` | Device and remote connections                                            |
| `src/daemon`                         | The headless CLI and host coordinator                                    |
| `src/shared`                         | Shared models, protocols and translations                                |
| `tools/fake-agent`                   | Scripted ACP agent for development and tests                             |
| `tools/workflow`                     | Release packaging and signing                                            |

### Service boundaries

- Keep UI requests narrow and typed. Validate untrusted arguments, project paths, permissions and responses at the service boundary. Use scoped channels for each session.
- Keep the host process responsible for credentials and persistent state. Keep credentials out of client messages. Review any new permission explicitly.
- Run the live service under Node.js. Bundle its workers with the native package and test them without a development checkout.

## Commands

| Command                      | What it does                                                |
| ---------------------------- | ----------------------------------------------------------- |
| `pnpm dev` or `pnpm desktop` | Run the native desktop with local services                  |
| `pnpm dev:gpui`              | Run isolated debug scenes                                   |
| `pnpm format:check`          | Check formatting (`pnpm format` fixes it)                   |
| `pnpm lint`                  | ESLint                                                      |
| `pnpm typecheck`             | Check services, desktop adapters, shared packages and tools |
| `pnpm typecheck:fast`        | Fast local type-check using `tsgo` (CI gates on `tsc`)      |
| `pnpm test`                  | Run full test suite (capped locally to 50% cores)           |
| `pnpm test:unit`             | Run fast unit & isolated unit tests                         |
| `pnpm test:integration`      | Run heavy forked integration tests                          |
| `pnpm test:changed`          | Run tests affected by local git changes                     |
| `pnpm build`                 | Type-check and build the native client and daemon           |
| `pnpm build:only`            | Run the same builds without rechecking types                |
| `pnpm build:services`        | Build the daemon and hosts into `out/`                      |
| `pnpm package`               | Build an unpacked app into `dist/`                          |

`pnpm dev` uses `Oinas Dev` in the platform application data directory. For isolated checkouts, set `KETTU_GPUI_DATA_DIR` to a separate absolute parent directory for each checkout. The profile is then `<parent>/Oinas`. The local agent CLI still uses its own authentication.

## Definition of done

- By default, run only the tests and checks that directly cover the change. Add focused tests for new behavior and regressions. For documentation-only edits, review the diff and check the affected text.
- For Rust, run `cargo test --locked <filter>` in the affected crate. For TypeScript, run `pnpm exec vitest run <test-file>` or the relevant adapter check. Scope formatting, linting, type checks and builds to the affected files or targets.
- For UI changes, exercise the affected interactions in the app. Check both languages when text or layout changes.
- Leave full suites, repository-wide checks, complete builds and the visual matrix to CI unless the user requests them or a specific risk cannot be verified with focused checks. Explain the reason before expanding local verification.
- After a failure, investigate and rerun the affected cases. Report unrelated failures separately and avoid repeating a full run to chase them.
- The TypeScript test suite covers security boundaries, stored data and agent protocols. Follow `tools/lint/test-hygiene.mjs` for test placement and `tools/testing/projects.mjs` for isolation. Keep failures visible and fix their causes.

## Conventions

- **Formatting**: Prettier (single quotes, no semicolons, 100 columns) and ESLint own the style; do not format against them.
- **Imports**: use the `@shared/*` alias instead of deep relative paths.
- **Shared code**: `src/shared` is a workspace package that clients outside the browser and Node.js run too. It uses only the globals `src/shared/runtime.d.ts` declares, and `pnpm typecheck` checks it against them; its Node.js-only and page-only files are listed in its `tsconfig.json`.
- **Comments**: English and ASCII only, and only when they say what the code cannot, such as the reason for a workaround or an edge case. No commented-out code.
- Choose maintained, license-compatible dependencies that serve the task. Check existing packages first and keep lockfiles in sync. Put native desktop dependencies in `native/desktop/Cargo.toml`, build-time packages in `devDependencies` and modules loaded at runtime outside the bundle in `dependencies`.
- **Docs**: `README.md` and `README.zh-CN.md`, `CONTRIBUTING.md` and `CONTRIBUTING.zh-CN.md`, and `ROADMAP.md` and `ROADMAP.zh-CN.md` are kept in sync; change both of a pair together. The README is for users; setup and commands live in `CONTRIBUTING.md`, and plans in the roadmap.
- When asked to commit, stage only the requested changes and check `git diff --cached`. Use English Conventional Commits with an imperative subject of at most 50 characters. Omit tool-generated trailers and attribution lines.
- **Language**: everything written into the repository is English (code, comments, commits, pull requests), except Chinese product copy, `README.zh-CN.md`, `CONTRIBUTING.zh-CN.md` and `ROADMAP.zh-CN.md`.

## Gotchas

- Match native window colors to `--bg-sidebar` in `tokens.css` to avoid flashes on load or theme changes. Keep native window controls and interactive title bar elements out of the drag region.
- Enter-to-send handlers must ignore IME composition, or Chinese, Japanese and Korean input sends half-typed text.
- The desktop app targets Windows (`win32-x64` and `win32-arm64`), while host services and remote tooling also support WSL, Linux/macOS SSH remotes and iOS devices. Code that spawns processes, resolves executables or compares paths handles Windows (`PATHEXT`, `.cmd` shims, case-insensitive comparison after `path.resolve` and `fs.realpath.native`) as well as POSIX remote/WSL environments (including a minimal `PATH`).
