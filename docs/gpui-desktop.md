# A native desktop interface for Kettu

Migration plan for the `rust` branch · [Roadmap](../ROADMAP.md) · [简体中文路线图](../ROADMAP.zh-CN.md)

The [GPUI](https://github.com/zed-industries/gpui) desktop runs local agents and restores conversations in an independent profile. It can run from [an unpacked desktop folder](../native/desktop/README.md#package-the-desktop) with a bundled Node host. Beyond local chat, `--live` connects the main workbench pages (Overview, Tasks, Artifacts, Routines, Marketplace, Workflows, Bots, Remote Desktop, Usage and Settings), project and worktree tools (Files, Git & PRs, Diff, Terminal) and the Board, Artifacts, Deck and Swarm side panels. The native desktop excludes the side browser and does not execute arbitrary web pages.

## Run the desktop

The [native workbench](../native/desktop/README.md) includes the sidebar, composer, Markdown conversation, tool and permission cards, split panes, side chat, settings and right-hand panels. Choose the entry point according to the data you need.

| Command                          | What it runs                                                   | Session data                         |
| -------------------------------- | -------------------------------------------------------------- | ------------------------------------ |
| `pnpm dev:gpui`                  | Debug client in `--demo` with sample projects and activity     | In-memory preview                    |
| `pnpm dev:gpui --empty --zh`     | Native new-session screen                                      | In-memory preview                    |
| `pnpm dev:gpui --test-host --zh` | Native client and the TypeScript test host with the fake agent | Temporary test directory             |
| `pnpm dev:gpui --live --zh`      | Debug client and the local TypeScript agent host               | Persistent GPUI development profile  |
| `pnpm desktop --zh`              | Release client connected to the local host from this checkout  | Persistent GPUI development profile  |
| `pnpm package:gpui`              | Build an unpacked desktop with its own runtime                 | Opens the GPUI profile on connection |
| `pnpm dev` or `pnpm preview`     | Native release client with the local service (`--live`)        | Persistent GPUI development profile  |

For isolated checkouts in `--live`, set `KETTU_GPUI_DATA_DIR` to a separate absolute parent directory before launch. The local agent CLI still uses its own authentication.

The [Rust transport](../native/desktop/src/host/transport.rs) selects a fixed Node entry point for each host mode. The [test adapter](../native/desktop/preview/test-host.ts) calls [`startTestHost`](../src/agent-host/testing/harness.ts) with a fixture agent and project. The [development entry point](../native/desktop/preview/run-live.mjs) builds the [local service](../native/desktop/preview/live-service.ts) and its workers from this checkout. The [packaged client](../native/desktop/package.mjs) uses only the executable and prebuilt entry under its adjacent `runtime` directory. A missing runtime is a connection error. All three use private standard input and output. None starts the standalone remote daemon; outbound remote hosts, opt-in local direct hosting and desktop sharing start only on explicit user action.

The [verification guide](../native/desktop/README.md#verify) separates protocol tests, visual scenarios and checks that start real services. The Windows visual matrix covers 14 scenarios, including four service layouts with fixed data. It exercises both themes and languages, wide and narrow windows, a 120 KiB reply and 1,002 messages across 16 history pages. Live sign-in and pixel-level comparisons with reference images require separate checks.

## Local services

Start with [a local project and an authenticated CLI](../native/desktop/README.md#work-with-a-local-agent). The packaged app defaults to `--local` and waits on the welcome screen until the user confirms connecting to this computer, which marks onboarding complete. Launching directly with `--live` on a fresh, isolated profile opens the two-step welcome and agents setup, which can be continued or skipped, while existing completed profiles skip it. The demo and `--test-host` remain isolated.

### Connection and ownership

- The `--live` scene starts the persistent service. The opt-in `--empty --check-services` test uses a disposable profile. The [native connection state](../native/desktop/src/host/live.rs) disables sending until the client has a checked agent or a current session snapshot. A disconnect preserves unconfirmed text as a draft. Projects and saved conversations arrive before the separate list of installed agents. The user can open a conversation or inspect a project while command discovery runs. Settings writes wait for registration. Reconnecting fetches the catalog again and reconciles rows by host session ID. It never sends a prompt on its own.
- The [local protocol](../native/desktop/preview/live-protocol.ts) validates an explicit set of versioned operations. The [client adapter](../native/desktop/preview/live-client.ts) translates them into the existing [host contract](../src/shared/agent-host.ts). Requests are ordered within a row so one agent's startup cannot block another session's cancellation. Each new subscription carries a distinct number to reject late frames.
- A SQLite exclusive lock protects the separate `Kettu GPUI Dev` profile (or the `KETTU_GPUI_DATA_DIR` override) until the service finishes shutting down. The operating system releases it after a crash. The agent host owns the persistent stores and CLI authentication. The desktop receives only display data and identifiers needed for its operations. Capturing private conversations with the preview suites is disabled.

### Desktop services

The [service adapter](../native/desktop/preview/live-services.ts) and [GPUI dispatcher](../native/desktop/src/host/services.rs) share the session pipe. A service request carries a row ID, a service name and a nonzero request number, while zero identifies a subscription event. Project operations require a path in the host catalog. See [the desktop guide](../native/desktop/README.md#desktop-services) for user entry points and shortcuts.

- Typed live services back **Overview**, **Tasks** (with per-step and round draft retention), **Board** (logs, output, confirmed stop and an optional floating view, off by default), **Swarm**, **Marketplace** (confirmed changes, Built-in Kettu MCP and configured MCP instance inspection, SHA-256-verified tool diffs and host-routed OAuth/backup-key flows without exposing secrets, env vars or local paths), **Workflows** (YAML validation and reviewed drafts), **Artifacts**, **Routines**, **Bots** and **Remote Desktop**.
- **Artifacts** supports bounded off-UI-thread raster image previews (`images/*.png|jpg|jpeg|gif`, static frames up to 4 MiB / 8,192 × 8,192 / 16M pixels, no SVG/HTML execution) with a native lightbox, numbered Open/Resolved comment annotations anchored across documents, slides, canvases and sheets (including slide pins), single-file export (`docx`, `md`, `pptx`, `xlsx` and `csv` up to 6 MiB per file), and detaching sync without deleting local files.
- Live sessions enforce workspace boundaries for Markdown file-line links, require explicit user confirmation before fetching external web link summaries (which contacts the target site), and bind [permission cards](../native/desktop/src/host/review.rs), review cards and GenUI answers to the displayed request. Tier-1 declarative GenUI specs render native fields, tabs, interactive tables and charts inline, updating `visibleWhen` conditions and dynamic expressions as the draft changes; Tier-2 HTML cards never execute or expose raw HTML and show only sanitized fallback text with a dismiss action.
- Returned plain-text drafts are previewed without consumption and dismissed one item at a time by in-process key, leaving multi-part or media drafts untouched on the host.
- Plain-text drafts and manual stashes for established sessions follow the **Restore last session** preference. While enabled, ordinary text is written in plain text to the isolated GPUI profile and never auto-sent. Detected sensitive content, slash commands and attachments are skipped, though detection cannot catch every secret, so users should not store keys in drafts. Turning that preference off clears only those saved draft and stash copies on disk.
- Host preferences validate against the shared schema and roll back on failure. Agent install and update tasks run in a dedicated serial lane so status refreshes and task cancellation stay responsive. The account adapter owns browser sign-in and token storage, while Usage reads host totals and opt-in local logs.
- **Model providers** and internal **credentials** ([live-providers.ts](../native/desktop/preview/live-providers.ts), [live-credentials.ts](../native/desktop/preview/live-credentials.ts)) manage discovered or custom providers, models, probes/model sync previews and per-agent routing with explicit confirmation. Installing or cancelling the officially signed protocol-conversion bridge component (`providerBridge`) is confirmed separately from enabling protocol conversion on a binding. Provider API keys, MCP backup keys, plugin secrets and bot secrets stay inside the locked GPUI profile (OS-encrypted where available, never exposed as raw secrets to the UI).
- **Managed SSH servers** ([live-ssh.ts](../native/desktop/preview/live-ssh.ts), in **Settings › Developer tools**) store server entries, credentials (refusing plaintext secret writes), opt-in `~/.ssh/config` imports and minimal redacted audit records without auto-reading `~/.ssh` or probing on load. Active SSH leases and local port forwards are reviewed and revoked under **Settings › Remote control** (**Remote & access**).
- **Storage** ([live-admin-storage.ts](../native/desktop/preview/live-admin-storage.ts)) keeps archived session overview and restoration and adds user-triggered asynchronous scanning plus two-step confirmed cleanup of regenerable caches (`caches`) inside the locked GPUI profile only. The host re-verifies profile lock, revision, expected bytes and file count before cleaning and surfaces partial failures or residual files; `threads.db` stays protected read-only, `search.db` is read-only without offline deletion, and rotated logs and update packages stay disabled without a bound process log folder or updater lock.
- [Project pins](../native/desktop/preview/live-projects.ts) and sidebar project groups stay independent of session pins. The adapter checks the catalog before and after each change, and `@` completion reads the selected project or active worktree even when the Files pane is closed.
- Project panels follow the active session worktree when present. Multi-tab file saves carry the editor's read version and confirm conflicts without discarding drafts. Git re-checks the working tree before confirmed commits or branch switches, keeps authorized sub-repositories read-only, opens working diffs from turn change rows or the **Diff** side panel and inspects worktree setup logs. The local **Deck** side panel previews the active local session's Slides artifact without affecting the full **Artifacts** page.
- GitHub pull request creation uses local `gh` and requires an already-pushed, synced GitHub branch. The host re-verifies the confirmed target (`headBranch`, `headOid`, `baseRepo`, `headRepo` and `headRef`) inside the repository lock before invoking `gh` and never pushes automatically.
- Each terminal belongs to a project or session worktree and a desktop row, with per-row request ordering and no replay after restart. Moving a terminal between the side panel and bottom dock keeps the same PTY.
- The bottom terminal dock temporarily falls back to the side panel below 760 logical pixels, may sit beneath a covering side panel at medium widths, and can pair with **Files** or **Git** on wide windows. Live profiles store placement and height, each session keeps its own open toggle during a run, and `Ctrl+W` closes within the focused area first.
- [Attachments](../native/desktop/preview/live-attachments.ts) are re-checked before prompt or queue dispatch, with drafts recovered on failure. [Session options](../native/desktop/preview/live-options.ts) use current host config and require confirmation before changing permission mode.
- [History search](../native/desktop/preview/live-search.ts) queries the host index across visible sessions and connected workbench resources, loading up to four earlier pages by per-session hash for exact conversation hits. [Session management](../native/desktop/preview/live-sessions.ts) verifies identity and pending work before archiving, and restoring requires a fresh subscription.
- Side questions (`Ctrl+J` or `/btw`), context and [request summaries](../native/desktop/preview/requests.ts) (up to 50 recent requests) share the active subscription and discard late frames. Raw provider logs and tool inputs stay in the host.
- **Remote hosts, direct hosting and Remote Desktop** ([live-hosts.ts](../native/desktop/preview/live-hosts.ts), [live-hosting.ts](../native/desktop/preview/live-hosting.ts), [live-remote-workspace.ts](../native/desktop/preview/live-remote-workspace.ts), [live-rd.ts](../native/desktop/preview/live-rd.ts)) stay idle until explicit user action:
  - **Outbound remote hosts & workspaces** (**Settings › Remote control**, titled **Remote & access**) pair computers via pairing link, confirmed SSH deployment or opt-in official-relay discovery under the signed-in account, reconnect or remove with snapshot-bound confirmation, and open isolated remote workspace windows restricted to whitelisted services (`options`, `sessions`, `projects`, `files`, `git`, `review`, `search`, `terminal`) and RPC methods. Official-relay outbound computer discovery ([live-remote-relay.ts](../native/desktop/preview/live-remote-relay.ts)) requires explicit opt-in, cloud services enabled and a dedicated short-lived relay credential valid only for the current session (never persisted, revoked when cloud services turn off or the app exits, never reusing ordinary access tokens or enabling inbound/reverse authorization; signed relay regions are not externally configured yet). Remote **Diff** uses the workspace's authorized Git service; remote **Terminal** works only when explicitly authorized by the remote host (clearing output on revocation and requiring a manual refresh), with no local PTY fallback. Remote workspaces still exclude **Deck**, local-disk attachments and privileged local actions. Outbound P2P reuses the optional `node-datachannel` component when available; without a configured signed region list, STUN/TURN or relay registration is not guaranteed.
  - **Remote Desktop viewer** (**Remote Desktop** page) connects to an online paired host over the binary data lane (`rd/control` + `rd/video`) with view/control mode, quality and display selection and bounded frame decoding, respecting relay restrictions.
  - **Opt-in local direct hosting & per-session desktop sharing** (**Settings › Remote control**) are off on every launch and never persisted. Direct hosting listens only after confirmation, creates pairing invites with 6-digit code approval and revokes paired devices, and never authorizes inbound terminal, admin RPC, relay, reverse control or side browser access. Local desktop sharing is authorized separately per session while direct hosting is listening, requires explicit confirmation, OS screen/input permissions and an officially signed Remote Desktop component (no dev/env binary overrides or auto-download), shows a global indicator and stops immediately on Stop, listener teardown or app exit.
- In `--live`, the side browser is not provided (web links open in your system browser) and arbitrary web/HTML execution is excluded. System notifications fire only in `--live` for background session events subject to OS permissions and stay off in preview runs. URL-based authorization stays outside this adapter. Automated desktop and visual runs so far have been exercised on Windows; macOS, Linux, live external sign-in/OAuth, paid provider calls and real-network remote or desktop sharing have not yet been verified on real machines.

### First working session

1. **Select a project and agent.** Populate the sidebar from `projects.list` and `sessions.list`. Use `projects.add` for a folder chosen by the user. Read `agents.list` and `agents.check` for availability. Show the selected agent's supported model and permission options.
2. **Open or create a session.** Use `sessions.create` for a new conversation. If the first prompt is included in that call, send it only once. Reuse the [session replica](../native/desktop/preview/replica.ts) for `sessions.watch` and `sessions.open`. Buffer early `session.patches`, apply them in order, recover sequence gaps with `sessions.snapshot` and load older messages with `sessions.page`.
3. **Run a turn.** Send follow-ups through `sessions.prompt`. Render streamed text, tool results and pending requests for the correct session. Route approval and denial through `permissions.respond` and cancellation through `sessions.cancel`. Reflect the host's confirmed state in the UI.
4. **Resume safely.** Release unused subscriptions with `sessions.unwatch`. Ignore late events from previous subscriptions. On reconnect, reconcile the session with the host before enabling actions.

### Acceptance checks

- Run the [real service and native window checks](../native/desktop/README.md#verify) in temporary profiles. Confirm file conflict handling, Git commit contents, branch switching, shell output and preference persistence. The window check also dispatches the editor's save shortcut and compares the file on disk.
- With a test account, check browser sign-in, cancellation, refresh and sign-out. Confirm that local CLI availability remains separate from Kettu account status.
- In a disposable project, select a real agent and model. Ask about a file with known contents and verify the answer and tool output. Send a follow-up that depends on the first turn.
- Deny a proposed edit and check that the file is unchanged. Approve a separate edit and verify its contents on disk. Cancel a running turn, then send another message.
- Check model and effort options in an open session, send a side question, then inspect the request summary. Rename and pin the session, search for a message, reopen it after a restart, archive and restore it.
- Switch between two sessions while one is streaming. Restart the native app, reopen the saved conversation and continue it without lost, duplicated or misrouted messages.
- Exercise missing authentication, a busy profile and a dropped host connection. Confirm visible errors, safe recovery and no automatic replay of an uncertain request. Rerun the isolated checks independently of live credentials.

## Architecture

| Owner                     | Responsibility                                                                                                      |
| ------------------------- | ------------------------------------------------------------------------------------------------------------------- |
| GPUI                      | Window, sidebar, split panes, conversation, Markdown, tools, permission cards, composer, files, Git views and menus |
| Bundled Node.js runtime   | Local adapter, workers, terminal and agent services                                                                 |
| Existing TypeScript hosts | Agent protocols, session state, persistence, search, terminal processes, plugins and remote connections             |

## Later interface work

Repeat input and accessibility checks on Windows, macOS and Linux. Verify each platform's shortcuts, display scaling and text input separately.

### Match the current workbench

Use the [light](../assets/workbench-light.webp) and [dark](../assets/workbench-dark.webp) workbench images for layout reference. They show a slide preview.

- Map the [theme tokens](./themes.md) and [built-in defaults](../native/desktop/assets/tokens.css) to native styles. Preserve user font sizes, reduced motion and reduced transparency. Inventory themes that rely on DOM selectors and document any missing equivalents before switching clients.
- Compare small and large windows in both languages and themes. Check line breaks, baselines, icon sizes, selected rows, spacing, shadows, focus rings and panel transitions. Review font rasterization differences separately from layout shifts.
- Use a variable-height list for the conversation. Keep the visible message anchored when loading older pages or resizing. Update the active Markdown block as text arrives, and invalidate earlier blocks when a later definition changes their meaning. Preserve text selection, copying, keyboard navigation and follow-at-bottom behavior.
- Move focus between native fields during Chinese input. Check composition, candidate placement, submission and cancellation.

### Deferred side browser

The native desktop does not embed a browser. Leave the side browser outside the desktop build and acceptance checks.

## Performance and release checks

The [Windows x64 benchmark](./desktop-performance.md) compares the native package with the previous desktop on the same machine. It includes [per-run measurements](./desktop-performance.csv) for startup, process memory, CPU, typing and reopening a long conversation.

Compare release builds on the same machine with the same display settings. Run each [fake agent scenario](../tools/fake-agent/options.ts) with the side browser closed. Repeat each run and keep the inputs and traces with the results.

| Workload                                                         | Observe                                                                                                    |
| ---------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `long-stream` while typing and scrolling                         | p95 time from input to visible text, frame intervals, missed frames and time from patch arrival to display |
| `large-history` while switching sessions and loading older pages | Time to the first usable frame, scroll position, selection and memory after repeated switches              |
| `tool-storm` and `parallel-permissions` in split panes           | Time to display a prompt, answer it and cancel a turn, with no lost or reordered updates                   |

Measure launch time, idle CPU, total process memory including the Node host, typing latency and unpacked size. State the load, hardware and sampling method. Compare interactive scenarios separately from a new session.

Check the editor, terminal processes, persisted settings, packaging and recovery on each target platform. Keep the GPUI profile isolated. Its unpacked application does not migrate data or install system integrations.
