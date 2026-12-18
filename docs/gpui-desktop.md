# A native desktop interface for Kettu

Migration plan for the `rust` branch · [Roadmap](../ROADMAP.md) · [简体中文路线图](../ROADMAP.zh-CN.md)

The [GPUI](https://github.com/zed-industries/gpui) desktop runs local agents and restores conversations in an independent profile. It can run from [an unpacked desktop folder](../native/desktop/README.md#package-the-desktop) with a bundled Node host. Users can inspect usage, manage preferences and their Kettu account, edit files, review Git changes and run a terminal. Keep Electron available for recovery and visual comparison. The first native release excludes the side browser.

## Current preview

The [native workbench](../native/desktop/README.md) includes the sidebar, composer, Markdown conversation, tool and permission cards, split panes, side chat, settings and right-hand panels. Choose the entry point according to the data you need.

| Command                          | What it runs                                                   | Session data                         |
| -------------------------------- | -------------------------------------------------------------- | ------------------------------------ |
| `pnpm dev:gpui --empty --zh`     | Native new-session screen                                      | In-memory preview                    |
| `pnpm dev:gpui --test-host --zh` | Native client and the TypeScript test host with the fake agent | Temporary test directory             |
| `pnpm dev:gpui --live --zh`      | Native client and the local TypeScript agent host              | Persistent GPUI development profile  |
| `pnpm desktop --zh`              | Release client connected to the local host from this checkout  | Persistent GPUI development profile  |
| `pnpm package:gpui`              | Build an unpacked desktop with its own runtime                 | Opens the GPUI profile on connection |
| `pnpm dev`                       | Electron development client with the existing services         | Electron development profile         |

The [Rust transport](../native/desktop/src/host/transport.rs) selects a fixed Node entry point for each host mode. The [test adapter](../native/desktop/preview/test-host.ts) calls [`startTestHost`](../src/agent-host/testing/harness.ts) with a fixture agent and project. The [development entry point](../native/desktop/preview/run-live.mjs) builds the [local service](../native/desktop/preview/live-service.ts) and its workers from this checkout. The [packaged client](../native/desktop/package.mjs) uses only the executable and prebuilt entry under its adjacent `runtime` directory. A missing runtime is a connection error. All three use private standard input and output. None starts the remote daemon.

The [verification guide](../native/desktop/README.md#verify) separates protocol tests, visual scenarios and checks that start real services. The Windows visual matrix covers 14 scenarios, including four service layouts with fixed data. It exercises both themes and languages, wide and narrow windows, a 120 KiB reply and 1,002 messages across 16 history pages. Live sign-in and pixel-level comparisons with Electron require separate checks.

## Next milestone for local services

Start with [a local project and an authenticated CLI](../native/desktop/README.md#work-with-a-local-agent). The packaged app shows a connection choice at launch. `--live` connects immediately. The existing backend and embedded browser remain unchanged. The demo and `--test-host` remain isolated.

### Connection and ownership

- The `--live` scene starts the persistent service. The opt-in `--empty --check-services` test uses a disposable profile. The [native connection state](../native/desktop/src/host/live.rs) disables sending until the client has a checked agent or a current session snapshot. A disconnect preserves unconfirmed text as a draft. Reconnecting fetches the catalog again and reconciles rows by host session ID. It never sends a prompt on its own.
- The [local protocol](../native/desktop/preview/live-protocol.ts) validates an explicit set of versioned operations. The [client adapter](../native/desktop/preview/live-client.ts) translates them into the existing [host contract](../src/shared/agent-host.ts). Requests are ordered within a row so one agent's startup cannot block another session's cancellation. Each new subscription carries a distinct number to reject late frames.
- A SQLite exclusive lock protects the separate `Kettu GPUI Dev` profile until the service finishes shutting down. The operating system releases it after a crash. The agent host owns the persistent stores and CLI authentication. The desktop receives only display data and identifiers needed for its operations. Capturing private conversations with the preview suites is disabled.

### Desktop services

The [service adapter](../native/desktop/preview/live-services.ts) and [GPUI dispatcher](../native/desktop/src/host/services.rs) share the session pipe. A service request carries a row ID, a service name and a nonzero request number. Zero identifies a subscription event. Project operations require a path in the host catalog. The user can [open a project and use its tools](../native/desktop/README.md#desktop-services) before sending a message.

- The host validates preferences against the shared settings schema and writes the supported fields to the GPUI profile. A failed save rolls back changes to the running host. The account adapter owns browser sign-in and token storage. The usage view reads totals and activity from the host.
- [Project pins](../native/desktop/preview/live-projects.ts) are independent of session pins. The adapter reads the catalog before the change and confirms the stored value afterwards. Typing `@` in a draft uses the selected project’s file list, even when the Files pane is closed.
- File saves carry the version seen by the editor. A conflicting save keeps the local draft. Git checks the working tree again before a confirmed commit or branch switch. A turn review shows the patch the agent reported, while the Git panel reads the current checkout.
- Each terminal belongs to a project and a desktop row. The host checks the session binding and terminal ID before forwarding input. Terminal requests are ordered per row so another session can continue independently.
- [Attachments](../native/desktop/preview/live-attachments.ts) are checked again before a prompt or queue request. The host creates the actual attachment references. The native composer retains the original selections until acceptance and recovers them on failure.
- [Permission cards](../native/desktop/src/host/review.rs) bind answers to the displayed request. Changing a command, option, question or field mapping invalidates an old answer, even when the request ID stays the same. The adapter validates option IDs and answer positions again before responding. [Session options](../native/desktop/preview/live-options.ts) use the current host configuration. Changing permission mode requires confirmation.
- [History search](../native/desktop/preview/live-search.ts) queries the existing host index across visible sessions. The client loads up to four earlier pages to find an exact entry, using a per-session hash instead of matching snippets. [Session management](../native/desktop/preview/live-sessions.ts) verifies identity and checks for pending work before archiving. Restoring a conversation requires a fresh subscription.
- Side questions, context and request summaries share the active subscription. Late replies from an earlier subscription are discarded. The [request summary](../native/desktop/preview/requests.ts) carries counts and timing for up to 50 recent requests. Raw provider logs and tool inputs stay in the host.

### First working session

1. **Select a project and agent.** Populate the sidebar from `projects.list` and `sessions.list`. Use `projects.add` for a folder chosen by the user. Read `agents.list` and `agents.check` for availability. Show the selected agent's supported model and permission options.
2. **Open or create a session.** Use `sessions.create` for a new conversation. If the first prompt is included in that call, send it only once. Reuse the [session replica](../native/desktop/preview/replica.ts) for `sessions.watch` and `sessions.open`. Buffer early `session.patches`, apply them in order, recover sequence gaps with `sessions.snapshot` and load older messages with `sessions.page`.
3. **Run a turn.** Send follow-ups through `sessions.prompt`. Render streamed text, tool results and pending requests for the correct session. Route approval and denial through `permissions.respond` and cancellation through `sessions.cancel`. Reflect the host's confirmed state in the UI.
4. **Resume safely.** Release unused subscriptions with `sessions.unwatch`. Ignore late events from previous subscriptions. On reconnect, reconcile the session with the host before enabling actions. Compare with the [Electron thread store](../src/renderer/src/stores/threads.ts).

### Acceptance checks

- Run the [real service and native window checks](../native/desktop/README.md#verify) in temporary profiles. Confirm file conflict handling, Git commit contents, branch switching, shell output and preference persistence. The window check also dispatches the editor's save shortcut and compares the file on disk.
- With a test account, check browser sign-in, cancellation, refresh and sign-out. Confirm that local CLI availability remains separate from Kettu account status.
- In a disposable project, select a real agent and model. Ask about a file with known contents and verify the answer and tool output. Send a follow-up that depends on the first turn.
- Deny a proposed edit and check that the file is unchanged. Approve a separate edit and verify its contents on disk. Cancel a running turn, then send another message.
- Check model and effort options in an open session, send a side question, then inspect the request summary. Rename and pin the session, search for a message, reopen it after a restart, archive and restore it.
- Switch between two sessions while one is streaming. Restart the native app, reopen the saved conversation and continue it without lost, duplicated or misrouted messages.
- Exercise missing authentication, a busy profile and a dropped host connection. Confirm visible errors, safe recovery and no automatic replay of an uncertain request. Rerun the isolated checks independently of live credentials.

## Responsibilities in the target architecture

| Owner                     | Responsibility                                                                                                                                           |
| ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GPUI                      | The window, sidebar, split panes, conversation, Markdown, tool and permission cards, composer, file tree, Git views, browser tabs, address bar and menus |
| Embedded Chromium         | Live pages, local HTML and remote development previews, DevTools and isolated web content such as artifacts                                              |
| Existing TypeScript hosts | Agent protocols, session state, persistence, search, terminal processes, plugins and remote connections                                                  |
| React                     | The web client and the existing Electron client during migration                                                                                         |

## Later interface work

Use Windows for the first live session checks. Before replacing Electron, repeat the input and layout checks on macOS and Linux, including X11 and Wayland. Test embedded browsing in a separate browser profile.

### Match the current workbench

Use the [light](../assets/workbench-light.webp) and [dark](../assets/workbench-dark.webp) workbench images for layout reference. They show a slide preview. Capture the browser tab separately in the current app with the same local page, viewport, display scale and fonts as the prototype.

- Map the [theme tokens](./themes.md) and [built-in defaults](../src/renderer/src/styles/tokens.css) to native styles. Preserve user font sizes, reduced motion and reduced transparency. Inventory themes that rely on DOM selectors and document any missing equivalents before switching clients.
- Compare small and large windows in both languages and themes. Check line breaks, baselines, icon sizes, selected rows, spacing, shadows, focus rings and panel transitions. Review font rasterization differences separately from layout shifts.
- Use a variable-height list for the conversation. Keep the visible message anchored when loading older pages or resizing. Update the active Markdown block as text arrives, and invalidate earlier blocks when a later definition changes their meaning. Preserve text selection, copying, keyboard navigation and follow-at-bottom behavior.
- Move focus between the composer, address bar and a form on the page during Chinese input. Check candidate placement and composition cancellation. Enter must confirm the composition without sending the message.

### Deferred side browser

This section describes a later integration. The local desktop build and its acceptance checks do not depend on an embedded browser.

Today the [browser pane](../src/renderer/src/features/browser/browser-pane.tsx) reports bounds to [Electron's browser views](../src/main/browser/views.ts). GPUI should own the same rectangle and the controls around it. Replace the Electron view binding while keeping the [browser state and commands](../src/shared/browser.ts). The existing [native messaging bridge](../native/browser-host/README.md) connects extensions to Kettu. It does not render pages.

Try the Chromium Embedded Framework (CEF) in windowless mode first. This lets the prototype test a GPUI menu or a live takeover overlay above a moving page. The integration is unproven.

1. **Compose the page.** Use the [CEF paint callbacks](https://cef-builds.spotifycdn.com/docs/158.0/classCefRenderHandler.html) to copy a frame into a texture the client owns before the callback returns. Check the pinned [GPUI renderer](https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/window.rs) on each platform. Its Apple-specific `paint_surface` path does not establish Windows texture support. Verify import, synchronization and release on Windows before depending on accelerated rendering.
2. **Route input.** Keep one transform for the displayed frame, pointer coordinates and IME candidate bounds. Capture the pointer during divider drags. Test fractional scaling, moving between displays, page zoom, scrolling, text selection, native popups and keyboard shortcuts. Discard stale frames after switching tabs.
3. **Preserve control.** Adapt the [CDP target interface](../src/main/browser/transport.ts) to [CEF's DevTools methods and events](https://cef-builds.spotifycdn.com/docs/158.0/classCefBrowserHost.html). Exercise navigation, screenshots, form input, annotations and docked DevTools on the visible tab. Enforce control ownership where commands and input are dispatched. On takeover, reject stale agent actions even if the overlay has yet to repaint.
4. **Preserve isolation.** Keep tabs associated with their session and ordinary pages in a shared persistent browser profile. Verify sign-in migration separately. Retain [navigation and permission restrictions](../src/main/browser/policy.ts), [HTML preview forwarding](../src/renderer/src/features/files/html-preview.ts) and separate sandboxes for [artifacts](../src/renderer/src/features/artifacts/artifact-iframe.tsx) and [GenUI](../src/renderer/src/features/session/genui/genui-html-frame.tsx). Never expose host RPC to arbitrary pages.

If texture integration is too costly, test windowed CEF in the same pane. A native child view can cover GPUI menus. A still image can cover a short transition, but agent control needs a live page and an overlay that intercepts input. Keep Electron available if either approach loses that behavior. A Windows-only WebView2 experiment can test basic previewing, but [platform and overlay support varies](https://github.com/longbridge/gpui-kit/blob/main/crates/webview/README.md).

## Checks before replacing Electron

Compare release builds on the same machine with the same display settings. Run each [fake agent scenario](../tools/fake-agent/options.ts) with the side browser closed. Repeat each run and keep the inputs and traces with the results.

| Workload                                                         | Observe                                                                                                    |
| ---------------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------- |
| `long-stream` while typing and scrolling                         | p95 time from input to visible text, frame intervals, missed frames and time from patch arrival to display |
| `large-history` while switching sessions and loading older pages | Time to the first usable frame, scroll position, selection and memory after repeated switches              |
| `tool-storm` and `parallel-permissions` in split panes           | Time to display a prompt, answer it and cancel a turn, with no lost or reordered updates                   |

Before switching the default client, verify that typing and scrolling improve consistently over Electron and the visual, accessibility and input checks pass. Record cold start, total process memory including the Node host, and package size separately. Repeat the comparison with a moving page when work on the side browser resumes.

Check the editor, terminal processes, persisted settings, auxiliary windows, notifications, packaging, updates and recovery on all three platforms. Keep the existing data format and an Electron launch path until users can switch back without losing work.
