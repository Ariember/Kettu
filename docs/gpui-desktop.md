# A native desktop interface for Kettu

Proposal for the `rust` branch · [Roadmap](../ROADMAP.md) · [简体中文路线图](../ROADMAP.zh-CN.md)

The goal is to keep typing, scrolling and switching sessions responsive while agents stream replies. Rebuild the desktop interface in Rust with [GPUI](https://github.com/zed-industries/gpui). Keep the current layout, appearance and interactions, including a live browser beside the conversation. Keep Electron as the reference and the shipping client until the replacement passes the checks below.

## Run the current preview

The [native workbench](../native/desktop/README.md) runs alongside Electron on the local `rust` branch. After installing the repository dependencies, run `pnpm dev:gpui --empty --zh` for a new session or `pnpm dev:gpui --test-host` for the isolated fake agent. Use `pnpm test:gpui:visual --matrix` on an interactive desktop to capture both themes, languages, sizes, splits and test-host interactions.

This phase covers the GPUI frontend. It preserves the existing hosts and leaves the embedded browser for a separate phase. The browser sections below describe the eventual integration. The preview uses temporary data and does not migrate a live profile.

## What stays where

| Owner                     | Responsibility                                                                                                                                           |
| ------------------------- | -------------------------------------------------------------------------------------------------------------------------------------------------------- |
| GPUI                      | The window, sidebar, split panes, conversation, Markdown, tool and permission cards, composer, file tree, Git views, browser tabs, address bar and menus |
| Embedded Chromium         | Live pages, local HTML and remote development previews, DevTools and isolated web content such as artifacts                                              |
| Existing TypeScript hosts | Agent protocols, session state, persistence, search, terminal processes, plugins and remote connections                                                  |
| React                     | The web client and the existing Electron client during migration                                                                                         |

## First prototype

Build one native window with a project list, a streaming conversation, an editable composer and a resizable browser pane. Use synthetic sessions and a separate browser profile so the prototype cannot change a user's sessions or sign-ins. Start on Windows to test composition and input early. Repeat the same checks on macOS and Linux, including X11 and Wayland, before expanding the rewrite.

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

## Connect the existing hosts

Add a versioned local adapter for the [host contract](../src/shared/agent-host.ts). Start with `sessions.watch` and `sessions.open`, buffer incoming `session.patches` until the snapshot arrives, then apply batches in sequence. Use `sessions.page` for history and `sessions.snapshot` to recover a gap. Discard replies from a previous session subscription. Compare with the [current thread store](../src/renderer/src/stores/threads.ts).

Keep a single writer for session data. Validate requests at the host boundary, expose only the methods each client needs and keep permissions and cancellation responsive during a flood of tool events. The [daemon](../src/daemon/hosts.ts) provides a starting point for running the hosts under Node. The native desktop client still needs its own window, browser, notifications and lifecycle handling.

## Decide whether to expand

Compare release builds on the same machine with the same display settings. Run each [fake agent scenario](../tools/fake-agent/options.ts) with the browser closed and with a live page visible. Repeat each run and keep the inputs and traces with the results.

| Workload                                                         | Observe                                                                                                                    |
| ---------------------------------------------------------------- | -------------------------------------------------------------------------------------------------------------------------- |
| `long-stream` while typing and scrolling                         | p95 time from input to visible text, frame intervals, missed frames and time from patch arrival to display                 |
| `large-history` while switching sessions and loading older pages | Time to the first usable frame, scroll position, selection and memory after repeated switches                              |
| `tool-storm` and `parallel-permissions` in split panes           | Time to display a prompt, answer it and cancel a turn, with no lost or reordered updates                                   |
| A moving page during resize and takeover                         | Flicker, clipping, stale frames, lost pointer capture, input reaching the wrong tab and clicks passing through the overlay |

Proceed only if typing and scrolling improve consistently over Electron and the visual, accessibility, input and browser checks pass. Record cold start, total process memory and package size separately. Bundling Chromium and a Node host may offset savings elsewhere.

Then migrate the remaining desktop views, including the editor, terminal, settings and auxiliary windows. Check packaging, updates and recovery on all three platforms. Keep the existing data format and an Electron launch path until users can switch back without losing work.
