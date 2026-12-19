# Kettu desktop in GPUI

This is the native workbench on the local `rust` branch. GPUI draws the window, editor input, conversation, menus, panels and settings.

Use `pnpm desktop --zh` for a [local agent session](../../docs/gpui-desktop.md#local-services) in a separate GPUI profile. Use `pnpm package:gpui` to build a desktop folder that runs outside the checkout. `pnpm dev` and `pnpm preview` also start the native desktop with local services.

## Run

Use the repository's Node.js and pnpm environment and install [rustup](https://rustup.rs/). On Windows use the MSVC toolchain with the Visual Studio C++ build tools and Windows SDK. The crate pins Rust in [rust-toolchain.toml](./rust-toolchain.toml). Run from the repository root.

```sh
pnpm install --frozen-lockfile
pnpm desktop --zh
```

`pnpm dev`, `pnpm preview` and `pnpm desktop` launch the release client directly in `--live`. Use `pnpm dev:gpui` for debug builds and isolated scenes. The debug client defaults to `--demo`, and the packaged client defaults to `--local`.

| Flag            | Starting state                                               |
| --------------- | ------------------------------------------------------------ |
| `--demo`        | Example projects, sessions, a slide deck and sample activity |
| `--empty`       | New session and empty project list                           |
| `--welcome`     | First-run language and setup screens                         |
| `--history`     | A long conversation                                          |
| `--permissions` | Pending approvals                                            |
| `--test-host`   | Temporary sessions on the existing TypeScript test host      |
| `--local`       | Welcome page with a button to connect to this computer       |
| `--live`        | Local agents, desktop services and saved GPUI sessions       |

Combine the scene with `--en` or `--zh`, `--light` or `--dark`, `--reduce-motion` and `--size 1280x820`. The minimum window size is 640 × 600 logical pixels. Use `pnpm build:gpui` for a release build. With the default Cargo target directory the Windows binary is `native/desktop/target/release/kettu-desktop.exe`.

## Package the desktop

Run `pnpm package:gpui` on the target computer. On Windows x64 the first build creates `dist/Kettu-GPUI-win32-x64/Kettu.exe`. The command prints the actual path and uses a fresh name if that directory already exists. Copy the entire directory, including `runtime` and the license notices.

Open **Kettu.exe**, choose the language and select **Connect to this computer** or press Enter. The packaged client defaults to `--local`. It opens the welcome page without starting a service, and confirming that connection marks onboarding complete.

Launching directly with `--live` on a fresh, isolated profile shows the two-step welcome and agents setup, which you can continue through or skip. An existing completed profile does not repeat it. A language chosen on the welcome screen is saved in the GPUI profile, while `--en` and `--zh` apply to a single launch. `Kettu.exe --version` reports the app version and build type.

The packaged client starts the adjacent Node runtime, prebuilt local adapter and workers (including `device-worker.cjs`, `agent-device` and verified optional current-platform device helpers from `out/helpers` when present). It runs without a development checkout or a global Node installation. Git, a shell and the selected agent's CLI must be available on the destination computer for their respective features. The test host remains a development feature.

Packaging uses the current standalone Node executable. If its license is missing beside the executable, packaging fetches the matching version's LICENSE from the Node.js repository. Set `KETTU_NODE_LICENSE` to the matching local license file to build offline.

## Work with a local agent

Install and sign in to the agent's CLI first. From the repository root run `pnpm dev:gpui --live --zh` for Chinese or `pnpm dev:gpui --live --en` for English. The native client starts a local Node process from this checkout. Development launches reuse the adapter build when its inputs are unchanged. Agents appear as detection progresses.

1. Start from a new session to resume recent work from the start list, or open a local folder from **Projects** or the project picker. You can pick a folder while the app detects agents and optionally isolate the session in a Git worktree. The last folder you pick takes precedence over session restore. Pin or group projects from the sidebar menu to organize your workspace. Project pins and session pins are saved separately.
2. Open the model menu in the composer. Click an agent on the left to preview its models, then select a model to switch agents or press Esc to keep the current one. Lists with more than six models include a search field, where the arrow keys and Enter pick a result. Check the permission mode before sending, or press `Shift+Tab` to cycle non-destructive modes without landing on Full access unexpectedly. The agent can run commands, change files and use your account according to those permissions, and Full access can skip approval prompts.
3. Type `/` for slash commands, including local `/btw` for side chat and `/swarm board` for the Swarm panel. Type `@` to find a project file or folder, using the arrow keys with `Tab` or `Enter` to step into folders or insert a path. Press `Up` or `Down` at the start or end of the composer to recall earlier prompts in the active session while keeping your unsent draft.
4. Add files or a project folder, or paste an image to send attachments. Answer approvals, questions, decisions, structured MCP forms, review cards and declarative GenUI cards inline. Stop cancels the current turn, and switching chats leaves it running on the host.
   - URL authorization cards show only the site origin. Approving once in a local `--live` session attempts to open a validated safe URL in your system browser, while remote, unsupported or unsafe requests can still be declined.
   - Declarative GenUI cards render fields, tabs, tables and charts inline and update `visibleWhen` conditions as you edit the draft.
   - On local Windows `--live` sessions with the system WebView2 runtime, Tier-2 HTML GenUI cards can be opened manually in an isolated offline WebView2 window. Scripts cannot run host commands, returned save, submit or done results require a second native GPUI confirmation, and failures or other platforms and modes keep sanitized fallback text with a dismiss button.
5. Click workspace links in Markdown (`path`, `path:line` or `file://` links inside the session workspace) to open that file and line. Click an external web link to open a confirmation prompt, where you can explicitly fetch a text summary (which contacts the site) before opening it in your system browser. Expand turn change rows to inspect patches or open live working diffs in the **Diff** or **Git** panel.
6. Use `Ctrl+J` or `/btw` for a side question on supported agents and **Requests** for recent model and token summaries. You can quote or fork a reply, rewind to an earlier prompt, preview and undo a turn's file edits, hand off a session, or edit and undo queued prompts.
7. Page back through long conversations, use `Ctrl+F` to search loaded messages and older history, read the loaded message outline (`Ctrl+Shift+J`), or press `Ctrl+K` to search saved conversations and connected workbench resources. Split panes keep their ratios and focus, and `Ctrl+W` closes within the active panel or bottom terminal area first before closing a parent tab.
8. Rename, pin and archive sessions from the sidebar, or restore them from **Archived sessions**. Returned plain-text drafts from failed turns or closed windows can be previewed, restored or dismissed one by one without touching multi-part or media drafts on the host. Reconnecting never repeats a prompt. **Retry failed turn** explicitly reruns a failed turn.

The default profile is `Kettu GPUI Dev` inside the platform application data directory, for example `%APPDATA%\Kettu GPUI Dev` on Windows. To isolate a test, set `KETTU_GPUI_DATA_DIR` to an absolute **parent** directory before launch. The host owns storage and uses the agent's normal CLI authentication. No other application's session data is imported.

Only one process can write to a profile at a time. After the last window closes, the desktop waits for its local host to stop the agents and release the profile. This can take a few seconds during startup. When switching builds, wait for the previous process to exit before connecting again.

Attachments are limited to 20 items and 20 MiB total per message, with a 3.75 MiB budget for images and copied files. Folders must stay inside the project. A queued message with attachments needs its original draft for editing, though you can still send or remove it after a restart. Simple text messages remain editable.

Plain-text drafts and manual stashes for established sessions follow the **Restore last session** preference. When enabled, ordinary composer text is stored in plain text inside the isolated GPUI profile and never sent automatically. Detected sensitive content, slash commands and attachments are skipped, though detection cannot catch every secret, so avoid typing keys or tokens into drafts. Turning that preference off clears only those saved draft and stash copies on disk. Unsent new-session drafts, attachments and side questions stay in memory, and quitting with a draft prompts for confirmation.

Live background events (approvals, completed turns and failures) can raise system notifications according to your notification settings and OS permissions, while preview scenes keep notifications off. The side browser, full web browsing/control and raw provider logs remain outside `--live`. The capture suites refuse `--live` and `--local` to keep private conversations out of test output.

### Desktop services

Start `pnpm desktop` or `pnpm dev:gpui --live` from the repository root. Open **Overview**, **Artifacts**, **Routines**, **Marketplace**, **Bots**, **Remote Desktop**, **Usage** or **Settings** from the sidebar. Inside a local project or session worktree, use the sidebar menu or right-hand panel for **Files**, **Git**, **Diff**, **Terminal**, **Board**, **Artifacts**, **Deck**, **Devices** and **Swarm**. Project tools work before you send a message to an agent.

- **Overview and Tasks** show pending inbox items and active workflow tasks, retaining task drafts per step and round.
- **Board and Swarm** inspect a session's background processes (logs, output, confirmed stop and an optional floating board, off by default) and live swarm activity.
- **Marketplace** browses plugins, skills and MCP servers with confirmation before applying changes. It inspects Built-in Kettu MCP, configured MCP server instances, staged SHA-256-verified tool diffs and host-routed OAuth or backup-key flows without exposing secrets, env vars or local paths. Local manual MCP entries support read-only paste preview, explicit local client-config scan and confirmed add, enable, disable and remove for supported HTTPS and standard `npx` or `uvx` entries. Enabled manual MCP servers apply to all agents and may run local programs or contact remote endpoints.
- **Workflows** opens the workflow library to edit YAML and review workflow drafts before running.
- **Artifacts, Deck, Routines and Bots** inspect artifacts with bounded raster image previews (`images/*.png|jpg|jpeg|gif`, static frames up to 4 MiB, native lightbox, no SVG or HTML execution), Open and Resolved comment annotations across documents, slides, canvases and sheets (with slide pins), slide presentation and the local **Deck** side panel. Artifacts also supports single-file export (`docx`, `md`, `pptx`, `xlsx` and `csv` up to 6 MiB per file) and detaching sync without deleting local files, alongside routines and bot chats.
- **Files** searches, creates, renames and edits text files up to 1 MiB across multiple tabs with version-checked saves (`Ctrl+S` / `Cmd+S`), conflict confirmation that keeps your draft and Markdown preview. On local workspaces it supports confirmed move-to-system-trash (failures never escalate to permanent deletion), separate confirmed permanent deletion and revealing paths in the system file manager, while remote workspaces restrict trash and file-manager reveal.
- **Git and Diff** show working-tree diffs (in **Git** or the **Diff** side panel), commits, local branches, read-only views of authorized sub-repositories and session worktree setup logs (with retry or skip). Git also reviews and creates GitHub pull requests through local `gh` on an already-pushed, synced GitHub branch, re-verifying the confirmed target on the host without auto-pushing.
- **Terminal** runs a real local shell in the project or worktree directory with split, rename, search (`Ctrl+F`) and stop. Local terminals also support confirmed execution of code blocks from completed assistant messages (with optional agent notification) and agent-control actions (**take over**, **hand back** and **revoke access**). Restarting never replays earlier commands or sessions.
- **Bottom terminal dock** opens from the **Terminal** tab menu (**Move to bottom**), returns via **Move to side panel** and resizes from its top edge without restarting the PTY. Live profiles remember dock placement and height, while each session keeps its own open state during the current run.
- **Dock width behavior** falls back to the side panel below 760 logical pixels, may let a side panel cover the chat at medium widths, and pairs the bottom terminal with **Files** or **Git** on wide windows.
- **Devices** opens only in started local sessions (unavailable remotely), scans local Android and iOS simulators, emulators and USB devices only when you ask, attaches a selected device with confirmation, shows on-demand static PNG screenshots (manual refresh, not H.264 video), sends bounded tap, text and hardware-button inputs and manages user and agent control handoff.
- **Remote control** is available in **Settings › Remote control**. Open **Remote Desktop** to view another computer. Connections start only on explicit user action.
  - **Outbound remote hosts** pair via pairing link, confirmed SSH deployment or opt-in official-relay discovery under the signed-in account. Outbound P2P reuses optional `node-datachannel` when available, with no STUN, TURN or relay registration guarantee unless a signed region list is configured.
  - **Find computers on your account** uses a separate, short-lived relay credential. Enable Kettu cloud and sign in under **Settings › Account**, then opt in to discovery. Signing out, disabling cloud or exiting releases the credential.
  - **Remote workspace windows** allow whitelisted session, project, files, Git, review, search and authorized terminal operations. Remote **Diff** uses authorized Git. Remote **Terminal** requires explicit remote-host authorization, clears its screen on revocation with a manual refresh, and never falls back to a local PTY. Remote workspaces exclude **Deck**, **Devices**, local-disk attachments, system trash and file-manager reveal.
  - **Remote Desktop viewer** connects to an online paired host over the binary data lane and respects relay restrictions.
  - **Remote access** starts off on each launch. Confirm the switch, then choose **Add device**. Scan the QR code in the mobile app or copy the invitation link and compare the six digits on both screens before approving. The optional short code sends the invitation to Kettu's account service and requires cloud access. Each invitation lasts up to five minutes and pairs one device. Same-account discovery requires confirmation on both devices.
  - **Connectivity** supports direct TCP over LAN or VPN, the free sponsored relay pool after sign-in, premium regions for eligible accounts and private relays added with a relay link. Test latency, drag rows or use the arrows to change priority, and turn off individual routes. The computer name, port, discovery, sleep and relay preferences persist. Access keys stay in protected host storage. Paired devices can be revoked and expire after 90 days of inactivity. Pairing grants no inbound terminal, administrative RPC, browser or reverse control.
  - **Per-session desktop sharing** requires separate authorization and a direct connection, an eligible premium relay or a private relay. The main and sponsored relays cannot carry desktop video. Sharing resets on restart. It requires confirmation, OS permissions and an officially signed Remote Desktop component (no dev or environment overrides and no auto-download), shows a global indicator and stops immediately on Stop or exit.
- **Usage and Account** show host usage totals, limits and opt-in local log scanning, keeping local CLI availability separate from Kettu sign-in (DPAPI on Windows and private daemon storage elsewhere).
- **Cloud sync** under **Settings › Account › Cloud sync** manually syncs a narrow whitelist of common preferences (**General**, **Appearance**, **Conversation** and **Notifications**) for signed-in official accounts with cloud services enabled. It never runs in the background and excludes other domains, sessions and all secrets or credentials. Sync keys require OS encryption, so keep your recovery code safe and note that copying it writes to the system clipboard.
- **Settings** manages GPUI preferences, agent install, update and cancel tasks, roles, memory and local permissions. Browser bridge settings remain outside GPUI.
  - **Permissions** reviews and resets project and artifact consents.
  - **Model providers** manages discovered and custom providers, confirmed bindings and routing, probes, model sync and encrypted credentials. Installing or cancelling the officially signed protocol-conversion bridge uses its own confirmation, separate from enabling conversion.
  - **Developer tools** manages **Managed SSH servers** with opt-in `~/.ssh/config` import, encrypted credentials and minimal audit records without auto-probing.
  - **Storage** covers archived sessions plus user-triggered scanning and two-step confirmed cleanup of regenerable GPUI profile caches only, keeping `threads.db` protected, `search.db` read-only and logs and updates disabled with reasons.
  - **Remote control** hosts the remote features above plus local device and SSH lease revocation.

The profile isolates GPUI settings and conversations. Files, Git and terminal commands operate on the selected folder or active worktree itself. Use a disposable checkout to try changes.

## Try the preview workbench

- Drag a session from the sidebar onto an edge of a conversation, resize the split and switch panes with different drafts. The session menu also offers right and bottom splits. Ctrl+1 through Ctrl+9 focus the numbered panes on Windows.
- Open the right panel to choose a tool. In the picker or the + menu, use the arrow keys and Enter, or press a letter shown beside an available tool. Artifacts can be filtered by session, project, computer or all computers. The preview includes only the local source.
- Drag tabs to reorder them. Use the tab count to find a hidden title, middle-click to close a tab or right-click for group actions. With the panel focused, Ctrl+W closes the active file or terminal before its parent tab. A sample file with unsaved edits must be saved to memory or reverted first.
- Use Ctrl+K for global search, Ctrl+F to find in a conversation, Ctrl+Shift+J for the message outline and Ctrl+/ for shortcuts on Windows. Ctrl+P opens the file picker in the file panel. Open navigation history with Ctrl+H or hold the back button.
- Type `/` or `@` at the end of a draft to open the command or file list. Arrow keys move the highlight. Enter, Tab or a click accepts the highlighted entry. In Artifacts, choosing a type adds the matching prompt to a new session draft.
- Edit a sample message and press Ctrl+Enter to continue from that point in a new session. The original conversation and draft stay available. The test host supports copying a previous message into the composer, with no automatic send.
- In a test-host conversation, click a command name to reuse it in your draft. Tab accepts the suggested reply and Esc dismisses it. Click the context ring to see the host's token counts. Switch between used and remaining context, then expand the breakdown to inspect individual tools and memory entries.
- After the first message in a test-host session, press Ctrl+J to ask the fake agent a side question. Enter sends the side draft, Shift+Enter adds a line and Ctrl+L returns to the main composer. Quote a main reply, insert a side answer in the main draft, or clear and undo the side history. A new accepted question ends the undo period. The preview supports text and follows the session's agent settings.
- Open Requests for a test-host session to inspect recent turns, token totals and the event timeline. Expanded records show a redacted projection of the protocol. Copy uses the same projection.
- Click a web link in the conversation to review the destination before opening it externally. Query strings and fragments are hidden in the prompt. Site preferences last only for this window.
- When a pending request is fully visible and the empty composer has focus, Esc declines it and Enter approves an ordinary request once. On Windows, use Ctrl+Enter to confirm a destructive command. A draft or an active IME composition takes precedence.
- Expand a completed tool group to follow its steps. A global search result can also reveal output inside a collapsed group. Expand a changed file to inspect the patch reported by the agent. Review compares the first file against the empty starting tree in the test host's temporary project. The file button in the header shows all patches reported by that turn. The adapter reads only files already reported in that session inside its temporary project. It runs no Git commands and cannot compare a user's checkout.
- In Overview, use J and K to move through requests, I for context and E to open the conversation. Ctrl+Enter approves the selected batch once. Esc closes the context or clears the selection before it can decline a request.
- In the sample Git panel, select a commit and expand a changed file to reveal more context or fold a hunk. Select text in the sample terminal and press Ctrl+L to put it in the draft.
- Choose a local folder to browse files read-only. Opening a file loads a bounded preview. Conversation export writes Markdown to a new file chosen in the save dialog. It refuses to overwrite existing files.
- For incremental replies, start `pnpm dev:gpui --test-host`. Try `/long-stream --size 120k --rate 120`, `/parallel-permissions`, `/tool-storm --count 40` and `/large-history` in separate new sessions. Queue a second prompt, switch sessions, review a request and cancel a turn during streaming.

## Isolation and scope

The sample scenes keep session data in memory and answer locally. The opt-in [preview adapter](./preview/test-host.ts) launches the repository's existing test host with a temporary data directory and the fake agent. It needs the source checkout and development dependencies at runtime. The versioned standard I/O protocol carries snapshots, ordered updates, older pages, queued prompts, approvals, cancellation, context summaries, recent requests, temporary file comparisons and independent side questions. The [side chat adapter](./preview/side.ts) shows up to 50 recent entries within a limit of 131,072 UTF-16 code units and up to 20 queued questions. The question and quote can each contain up to 16,000 UTF-16 code units. For each expanded request, [the adapter](./preview/records.ts) limits the redacted records to 160 entries, 64 KiB and 4,096 lines. It reports omitted entries. Closing the app shuts the host down and requests cleanup of its temporary data.

The sample and test-host scenes leave saved sessions, credentials and the live profile alone. Settings changes in those scenes last only for the current run. In `--live`, the host saves supported preferences in `settings.json` inside the GPUI profile. The side browser and full web control remain outside `--live`, and web links open in your system browser. Isolated offline WebView2 HTML GenUI cards are manual-only in local Windows `--live` with native GPUI confirmation, while other modes, platforms and failures keep text fallback and dismiss. Remote workspaces keep **Deck**, **Devices**, local-disk attachments, system trash, file-manager reveal and local PTY fallback unavailable.

[build.rs](./build.rs) and [assets.mjs](./assets.mjs) compile the existing font files, icon paths, translations, shortcut definitions and light and dark color tokens into the executable. GPUI uses native font rasterization and platform fallback fonts. CSS selectors, custom DOM rules and third-party web themes have no native equivalent here. Check line wrapping and UI scale on the target display.

## Verify

From the repository root, run `pnpm test:gpui` for Rust tests, the isolated test host and the live adapter contract against a simulated host port. This requires no agent credentials.

Two opt-in checks start the real Node host. Both use a temporary profile and Git repository, run a shell command and send no agent prompts. They need Git and a working local shell. See the [live acceptance checks](../../docs/gpui-desktop.md#acceptance-checks) for manual checks that use an account.

1. From the repository root, run `node native/desktop/preview/live-service-check.mjs`. It checks startup, agent detection, crash recovery, file conflicts and deletion, Git diffs, commits, branch switching, terminal output, project pins and preferences after restart. Add `--package dist/Kettu-GPUI-win32-x64` to check the native executable and run the workspace checks against a relocated copy of the packaged runtime.
2. On an interactive desktop, run the following from `native/desktop`. It captures only the initial empty window, then dispatches Enter on the welcome screen to connect to the temporary host. It checks signed-out account status, usage, project pins, `@` completion, editor input and save, attachment selection, Git changes and shell output and cleanup.

```sh
cargo run --locked --features visual-tests -- --empty --check-services ../../out/gpui-workspace
```

On an interactive Windows desktop with PowerShell 7.3 or newer, run the packaged window check from the repository root. It copies the desktop to a temporary path with spaces and Chinese characters, verifies the welcome page has no host or profile, sends Enter to that window and checks that the bundled Node service starts and stops with the app. It then reopens the same disposable profile with `--live` and uses Windows UI Automation to confirm the local project picker is ready. It sends no agent prompts.

```powershell
pwsh -NoProfile -File native/desktop/preview/windows-package.ps1 -Package dist/Kettu-GPUI-win32-x64
```

To run the compiler and lint checks from this directory use the pinned toolchain.

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo clippy --locked --all-targets --features visual-tests -- -D warnings
cargo clippy --locked --all-targets --features bundled-host -- -D warnings
cargo build --locked
```

On an interactive desktop, run one of the following from the repository root. These commands build with the optional `visual-tests` feature. Run `pnpm build:gpui` again for the regular release binary.

```sh
pnpm test:gpui:visual
pnpm test:gpui:visual --matrix
pnpm test:gpui:visual --host
pnpm test:gpui:visual --services
```

The default suite exercises Chinese and English, both palettes, onboarding and the test host. The matrix adds narrow windows, reduced motion, history, permissions, a second test-host run with vertically stacked panes and the four service layouts. Use `--host` for repeated host measurements. Use `--services` for the service layouts alone. Those layouts use fixed responses in an empty scene and never open a live profile. To capture remote control settings, mobile pairing and verification, relay status, Remote Desktop hub states and model provider editing with purely in-memory fixture responses (no subprocess, socket, real host or credential store), run the following from `native/desktop` with the `visual-tests` feature:

```sh
cargo run --locked --features visual-tests -- --empty --capture-remote ../../out/gpui-remote
```

Run `node native/desktop/preview/live-hosting.test.mjs` from the repository root to exercise a loopback TCP connection, mobile pairing over simulated relays, account approval, short-code cancellation, relay changes and device revocation. These checks use temporary profiles and synthetic credentials.

Each run stores the GPUI window's own frames in a fresh directory under `out/gpui-visual/`. The full suite dispatches events to that window, checks the resulting state, exercises side questions, panel selection and tab management, and tests workflow YAML with the existing host parser. Compare captures with reference images at the same logical size, display scale and language.

To check a pair of actual window captures, use `cargo run --locked --example compare -- reference.png gpui.png` from this directory. Supply 8-bit PNGs of the same scene, cropped to the same client area with matching display scale. The tool prints JSON with the image dimensions and counts mismatched RGB pixels, mismatched alpha values and pixels where at least one RGB channel differs by 32 or more. It aligns the top left corners and reports unmatched edges separately, without resizing. The example exits with 0 for identical images, 1 for any difference including size and 2 for invalid input. Inspect differences in antialiasing, timing and sample data separately from layout changes.

On Windows, run `pwsh -NoProfile -File native/desktop/preview/windows-uia.ps1` from the repository root to exercise the accessible tree in a debug build. The script connects Windows UI Automation only to its own test window and starts an isolated 40-tool session. The normal streaming benchmark runs separately. The search test checks that accessibility stays active as it expands a tool result below the sticky header. Duplicate accessibility nodes fail the debug run.

The host run writes `host/metrics.json`. It cancels one reply after exercising the queue. During a second 120 KiB reply it scrolls back to the first section, resumes following the new text and verifies the final length and section order. While following the tail, GPUI can reuse the height of completed Markdown blocks above the viewport. The `reusedBlocks` count is a sample before cancellation. Scrolling away from the tail, selecting text and activating the accessibility tree restore the full set of blocks.

On Windows the ordinary captures open without taking foreground focus. Host benchmarks request foreground focus for frame timing. `activeAtStart` and `activeAtEnd` report window activation at the boundaries of the typing interval. Check each histogram's sample count. When the window is inactive or throttled, presentation timing may be unavailable.

The `typedKeyToPaint` measurement starts before a simulated keystroke and ends in the GPUI paint pass containing the updated draft. GPUI's separate `inputToPresent` profiler can have fewer samples when text is committed after dispatch. The approval and cancellation measurements include the host round trip and polling interval. These measurements exclude physical display latency.

A passing run checks interactions and data integrity with local or fixture data. Automated checks exercised so far have run on Windows only, covering packaging, visual suites, Windows local loopback dual-profile direct-connection pairing, project listing and revocation, and local real-paired desktop sharing acceptance checks over both simulated helper-bridge paths with synthetic frames and input.

Cross-machine connections, actual OS input injection, real mobile device control, real third-party login, live cloud sign-in and sync, paid provider calls, visual parity with reference frames, hardware IME composition and candidate placement, assistive technology, platform window controls, macOS and Linux still require separate real-machine verification. The unpacked build has no installer, update channel or automatic migration of an older desktop profile.
