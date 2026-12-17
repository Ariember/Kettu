# A native desktop interface for Kettu

Migration plan for the `rust` branch · [Roadmap](../ROADMAP.md) · [简体中文路线图](../ROADMAP.zh-CN.md)

The [GPUI](https://github.com/zed-industries/gpui) workbench is ready for service integration. The next goal is to complete a real task in a local project, restart the native app and continue the same conversation. Keep Electron available for daily work and visual comparison. Visual refinements and the side browser can follow the service work.

## Current preview

The [native workbench](../native/desktop/README.md) includes the sidebar, composer, Markdown conversation, tool and permission cards, split panes, side chat, settings and right-hand panels. Choose the entry point according to the data you need.

| Command                          | What it runs                                                   | Session data                 |
| -------------------------------- | -------------------------------------------------------------- | ---------------------------- |
| `pnpm dev:gpui --empty --zh`     | Native new-session screen                                      | In-memory preview            |
| `pnpm dev:gpui --test-host --zh` | Native client and the TypeScript test host with the fake agent | Temporary test directory     |
| `pnpm dev`                       | Electron development client with the existing services         | Electron development profile |

The [Rust transport](../native/desktop/src/host/transport.rs) starts a [Node adapter](../native/desktop/preview/test-host.ts) over standard input and output. The adapter calls [`startTestHost`](../src/agent-host/testing/harness.ts). Its streaming replies, tool events, permissions, queues and history exercise the host protocol. The agent and project are fixtures. There is no GPUI launch option for live services yet.

The Windows preview passed `pnpm test:gpui` and the ten scenarios in `pnpm test:gpui:visual --matrix`. The visual checks cover both themes and languages, wide and narrow windows, a 120 KiB reply and 1,002 messages across 16 history pages. Those checks establish a regression baseline. They do not establish live account access or pixel parity.

## Next milestone for local services

Connect the native client to the existing local TypeScript services. Start with one installed, authenticated agent in a user-selected project. Keep the backend and the embedded browser unchanged. Preserve the demo and `--test-host` as separate, reproducible test modes.

### Connection and ownership

- Add an explicit live mode to the native launcher. Report connecting, ready, disconnected and failed states. A missing executable, expired login or incompatible protocol should explain what to fix. Never fall back to a sample reply or send a prompt again after an ambiguous disconnect.
- Reuse the [host contract](../src/shared/agent-host.ts) behind a versioned local adapter. Validate requests at the host boundary and expose only the methods the client needs. The [Electron host](../src/main/agent-host.ts) shows how the app starts and supervises the agent service. The [daemon](../src/daemon/hosts.ts) shows how to run hosts under Node, but also starts remote access. Keep the desktop connection local.
- Keep one writer for each profile. Use a separate, persistent development profile for restart tests. Let the existing services own sessions, agent configuration and credentials. Keep secrets out of GPUI state, logs and test captures. Surface a profile conflict before starting a second writer.

### First working session

1. **Select a project and agent.** Populate the sidebar from `projects.list` and `sessions.list`. Use `projects.add` for a folder chosen by the user. Read `agents.list` and `agents.check` for availability. Show the selected agent's supported model and permission options.
2. **Open or create a session.** Use `sessions.create` for a new conversation. If the first prompt is included in that call, send it only once. Reuse the [session replica](../native/desktop/preview/replica.ts) for `sessions.watch` and `sessions.open`. Buffer early `session.patches`, apply them in order, recover sequence gaps with `sessions.snapshot` and load older messages with `sessions.page`.
3. **Run a turn.** Send follow-ups through `sessions.prompt`. Render streamed text, tool results and pending requests for the correct session. Route approval and denial through `permissions.respond` and cancellation through `sessions.cancel`. Reflect the host's confirmed state in the UI.
4. **Resume safely.** Release unused subscriptions with `sessions.unwatch`. Ignore late events from previous subscriptions. On reconnect, reconcile the session with the host before enabling actions. Compare with the [Electron thread store](../src/renderer/src/stores/threads.ts).

### Acceptance checks

- In a disposable project, select a real agent and model. Ask about a file with known contents and verify the answer and tool output. Send a follow-up that depends on the first turn.
- Deny a proposed edit and check that the file is unchanged. Approve a separate edit and verify its contents on disk. Cancel a running turn, then send another message.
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

### Keep the browser inside the right pane

Today the [browser pane](../src/renderer/src/features/browser/browser-pane.tsx) reports bounds to [Electron's browser views](../src/main/browser/views.ts). GPUI should own the same rectangle and the controls around it. Replace the Electron view binding while keeping the [browser state and commands](../src/shared/browser.ts). The existing [native messaging bridge](../native/browser-host/README.md) connects extensions to Kettu. It does not render pages.

Try the Chromium Embedded Framework (CEF) in windowless mode first. This lets the prototype test a GPUI menu or a live takeover overlay above a moving page. The integration is unproven.

1. **Compose the page.** Use the [CEF paint callbacks](https://cef-builds.spotifycdn.com/docs/158.0/classCefRenderHandler.html) to copy a frame into a texture the client owns before the callback returns. Check the pinned [GPUI renderer](https://github.com/zed-industries/gpui/blob/main/crates/gpui/src/window.rs) on each platform. Its Apple-specific `paint_surface` path does not establish Windows texture support. Verify import, synchronization and release on Windows before depending on accelerated rendering.
2. **Route input.** Keep one transform for the displayed frame, pointer coordinates and IME candidate bounds. Capture the pointer during divider drags. Test fractional scaling, moving between displays, page zoom, scrolling, text selection, native popups and keyboard shortcuts. Discard stale frames after switching tabs.
3. **Preserve control.** Adapt the [CDP target interface](../src/main/browser/transport.ts) to [CEF's DevTools methods and events](https://cef-builds.spotifycdn.com/docs/158.0/classCefBrowserHost.html). Exercise navigation, screenshots, form input, annotations and docked DevTools on the visible tab. Enforce control ownership where commands and input are dispatched. On takeover, reject stale agent actions even if the overlay has yet to repaint.
4. **Preserve isolation.** Keep tabs associated with their session and ordinary pages in a shared persistent browser profile. Verify sign-in migration separately. Retain [navigation and permission restrictions](../src/main/browser/policy.ts), [HTML preview forwarding](../src/renderer/src/features/files/html-preview.ts) and separate sandboxes for [artifacts](../src/renderer/src/features/artifacts/artifact-iframe.tsx) and [GenUI](../src/renderer/src/features/session/genui/genui-html-frame.tsx). Never expose host RPC to arbitrary pages.

If texture integration is too costly, test windowed CEF in the same pane. A native child view can cover GPUI menus. A still image can cover a short transition, but agent control needs a live page and an overlay that intercepts input. Keep Electron available if either approach loses that behavior. A Windows-only WebView2 experiment can test basic previewing, but [platform and overlay support varies](https://github.com/longbridge/gpui-kit/blob/main/crates/webview/README.md).

## Checks before replacing Electron

Compare release builds on the same machine with the same display settings. Run each [fake agent scenario](../tools/fake-agent/options.ts) with the browser closed and with a live page visible. Repeat each run and keep the inputs and traces with the results.

| Workload                                                         | Observe                                                                                                                    |
| ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `long-stream` while typing and scrolling                         | p95 time from input to visible text, frame intervals, missed frames and time from patch arrival to display                 |
| `large-history` while switching sessions and loading older pages | Time to the first usable frame, scroll position, selection and memory after repeated switches                              |
| `tool-storm` and `parallel-permissions` in split panes           | Time to display a prompt, answer it and cancel a turn, with no lost or reordered updates                                   |
| A moving page during resize and takeover                         | Flicker, clipping, stale frames, lost pointer capture, input reaching the wrong tab and clicks passing through the overlay |

Before switching the default client, verify that typing and scrolling improve consistently over Electron and the visual, accessibility, input and browser checks pass. Record cold start, total process memory and package size separately. Bundling Chromium and a Node host may offset savings elsewhere.

Check the editor, terminal processes, persisted settings, auxiliary windows, notifications, packaging, updates and recovery on all three platforms. Keep the existing data format and an Electron launch path until users can switch back without losing work.
