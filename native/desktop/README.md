# Kettu desktop in GPUI

This is the native workbench on the local `rust` branch. GPUI draws the window, editor input, conversation, menus, panels and settings.

Use `pnpm desktop --zh` for a [local agent session](../../docs/gpui-desktop.md#local-services) in a separate GPUI profile. Use `pnpm package:gpui` to build a desktop folder that runs outside the checkout. `pnpm dev` and `pnpm preview` also start the native desktop with local services.

## Run

Use the repository's Node.js and pnpm environment and install [rustup](https://rustup.rs/). On Windows use the MSVC toolchain with the Visual Studio C++ build tools and Windows SDK. The crate pins Rust in [rust-toolchain.toml](./rust-toolchain.toml). Run from the repository root.

```sh
pnpm install --frozen-lockfile
pnpm desktop --zh
```

For development use `pnpm dev:gpui` with one of these scenes. The debug client defaults to `--demo`. The packaged client defaults to `--local`.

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

Open **Kettu.exe**, choose the language and select **Connect to this computer** or press Enter. The welcome page opens without starting a service. Launch with `--live` to connect immediately. A language selected on the welcome screen is saved in the GPUI profile. `--en` and `--zh` apply to a single launch. `Kettu.exe --version` reports the app version and build type.

The packaged client starts the adjacent Node runtime, prebuilt local adapter and workers. It runs without a development checkout or a global Node installation. Git, a shell and the selected agent's CLI must be available on the destination computer for their respective features. The test host remains a development feature.

Packaging uses the current standalone Node executable. If its license is missing beside the executable, packaging fetches the matching version's LICENSE from the Node.js repository. Set `KETTU_NODE_LICENSE` to the matching local license file to build offline.

## Work with a local agent

Install and sign in to the agent's CLI first. From the repository root run `pnpm dev:gpui --live --zh` for Chinese or `pnpm dev:gpui --live --en` for English. The native client starts a local Node process from this checkout. Development launches reuse the adapter build when its inputs are unchanged. Agents appear as detection progresses.

1. Open a local folder from **Projects** or the project picker. You can choose a folder while the app detects agents. The last folder you choose takes precedence over session restore. If the connection fails, choose it again after reconnecting. The selected directory is the agent's working directory. Pin a project from the sidebar menu to keep it near the top. Project pins and session pins are saved separately.
2. Open the model menu in the composer. Click an agent on the left to preview its models. Select a model to switch agents, or press Esc to keep the current selection. Lists with more than six models have a search field. Use the arrow keys and Enter to pick a result. Check the permission mode before sending. The agent can run commands, change files and use your account according to those permissions. Full access can skip approval prompts.
3. Type `@` to find a project file and Tab to insert its path. To send attachments, add files or a project folder, or paste an image. Inspect tool results and grant or deny requests on the matching card. Review questions and forms before submitting. Stop cancels the current turn. Switching chats leaves the turn running on the host.
4. Open the model menu to change supported model, reasoning and speed options. Permission changes require confirmation. A queued change takes effect when the host applies it. Use Ctrl+J for a side question on supported agents and **Requests** for recent model and token summaries.
5. Use Ctrl+K to search saved conversations, including unopened sessions. Rename, pin and archive sessions from the sidebar. **Archived sessions** lists conversations you can restore. Reopen the same profile to continue. After a disconnect, check the restored history before resending anything. Reconnecting never repeats a prompt. **Retry failed turn** explicitly asks the host to run a failed turn again.

The default profile is `Kettu GPUI Dev` inside the platform application data directory, for example `%APPDATA%\Kettu GPUI Dev` on Windows. To isolate a test, set `KETTU_GPUI_DATA_DIR` to an absolute **parent** directory before launch. The host owns storage and uses the agent's normal CLI authentication. No other application's session data is imported.

Only one process can write to a profile at a time. After the last window closes, the desktop waits for its local host to stop the agents and release the profile. This can take a few seconds during startup. When switching builds, wait for the previous process to exit before connecting again.

Attachments are limited to 20 items and 20 MiB total per message. Images and copied files have a smaller budget of 3.75 MiB. Folders must be inside the project. A queued message with attachments requires its original draft for editing. After a restart you can still send or remove it. Simple text messages remain editable. Unsent drafts, attachments and side questions are kept in memory. Quitting with a draft prompts for confirmation.

The local client supports notes, questions and structured MCP forms. URL-based authorization, raw provider logs, remote hosts, workflows and the side browser remain outside this adapter. The capture suites refuse `--live` and `--local` to keep private conversations out of test output.

### Desktop services

Start `pnpm dev:gpui --live` from the repository root. Open **Usage** or **Settings** from the sidebar. For project tools, open a folder and use its sidebar menu to choose **Files**, **Git** or **Open in terminal**. You can use these tools before sending a message to an agent.

- **Usage** reads host totals, limits and activity. Importing local agent logs is opt-in. Clearing the record requires confirmation.
- **Settings** saves supported preferences in the locked GPUI profile. Restoring a session opens the last selected conversation without sending a prompt. Sections without a native implementation are unavailable.
- **Account** shows local CLI availability separately from Kettu sign-in. Sign-in opens a browser on request. Windows protects the refresh token with DPAPI. Other platforms use the daemon's private file storage.
- **Files** lets you search by name, create or rename entries, edit text files up to 1 MiB and preview Markdown. Ctrl+S on Windows and Linux or Cmd+S on macOS saves against the version read. If another program changes the file, the editor keeps your draft. Masked content is read-only. **Confirmed deletion is permanent.**
- **Git** shows the working tree, file diffs, local branches and commit history. Review the selection and confirm before committing or switching branches.
- **Terminal** starts a real shell in the selected project. Commands affect the local computer. Split, rename or stop terminals from the panel.

The profile isolates GPUI settings and conversations. Files, Git and terminal commands operate on the selected folder itself. Use a disposable checkout to try changes.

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

The sample and test-host scenes leave saved sessions, credentials and the live profile alone. Settings changes in those scenes last only for the current run. In `--live`, the host saves supported preferences in `settings.json` inside the GPUI profile. The side browser is outside this phase.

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

The default suite exercises Chinese and English, both palettes, onboarding and the test host. The matrix adds narrow windows, reduced motion, history, permissions, a second test-host run with vertically stacked panes and the four service layouts. Use `--host` for repeated host measurements. Use `--services` for the service layouts alone. Those layouts use fixed responses in an empty scene and never open a live profile.

Each run stores the GPUI window's own frames in a fresh directory under `out/gpui-visual/`. The full suite dispatches events to that window, checks the resulting state, exercises side questions, panel selection and tab management, and tests workflow YAML with the existing host parser. Compare captures with reference images at the same logical size, display scale and language.

To check a pair of actual window captures, use `cargo run --locked --example compare -- reference.png gpui.png` from this directory. Supply 8-bit PNGs of the same scene, cropped to the same client area with matching display scale. The tool prints JSON with the image dimensions and counts mismatched RGB pixels, mismatched alpha values and pixels where at least one RGB channel differs by 32 or more. It aligns the top left corners and reports unmatched edges separately, without resizing. The example exits with 0 for identical images, 1 for any difference including size and 2 for invalid input. Inspect differences in antialiasing, timing and sample data separately from layout changes.

On Windows, run `pwsh -NoProfile -File native/desktop/preview/windows-uia.ps1` from the repository root to exercise the accessible tree in a debug build. The script connects Windows UI Automation only to its own test window and starts an isolated 40-tool session. The normal streaming benchmark runs separately. The search test checks that accessibility stays active as it expands a tool result below the sticky header. Duplicate accessibility nodes fail the debug run.

The host run writes `host/metrics.json`. It cancels one reply after exercising the queue. During a second 120 KiB reply it scrolls back to the first section, resumes following the new text and verifies the final length and section order. While following the tail, GPUI can reuse the height of completed Markdown blocks above the viewport. The `reusedBlocks` count is a sample before cancellation. Scrolling away from the tail, selecting text and activating the accessibility tree restore the full set of blocks.

On Windows the ordinary captures open without taking foreground focus. Host benchmarks request foreground focus for frame timing. `activeAtStart` and `activeAtEnd` report window activation at the boundaries of the typing interval. Check each histogram's sample count. When the window is inactive or throttled, presentation timing may be unavailable.

The `typedKeyToPaint` measurement starts before a simulated keystroke and ends in the GPUI paint pass containing the updated draft. GPUI's separate `inputToPresent` profiler can have fewer samples when text is committed after dispatch. The approval and cancellation measurements include the host round trip and polling interval. These measurements exclude physical display latency.

A passing run checks interactions and data integrity. Visual parity still requires inspection of the frames, hardware IME composition and candidate placement, assistive technology, platform window controls and behavior on macOS, Windows and Linux. The unpacked build has no installer, update channel or automatic migration of an older desktop profile.
