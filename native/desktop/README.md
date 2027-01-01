# Oinas desktop in GPUI

Develop the native workbench directly on `main`. GPUI draws the window, editor input, conversation, menus, panels and settings. See [desktop releases](../../CONTRIBUTING.md#desktop-releases) for packaging on GitHub Actions.

Use `pnpm dev --zh` for a [local agent session](../../docs/gpui-desktop.md#local-services) in a separate GPUI profile. Use `pnpm package:gpui` to build a desktop folder that runs outside the checkout.

## Run

Use the repository's Node.js and pnpm environment and install [rustup](https://rustup.rs/). The crate pins Rust in [rust-toolchain.toml](./rust-toolchain.toml).

- **Windows** — Use MSVC with the Visual Studio C++ build tools and Windows SDK. The built-in browser and previews that require browser APIs use the Microsoft Edge WebView2 Runtime.
- **macOS** — Install Xcode with the Metal toolchain. The WebKit helper uses the system frameworks.
- **Linux** — Install a C/C++ toolchain and the X11, Wayland and WebKitGTK development packages listed in [gpui-linux-deps.sh](../../tools/workflow/gpui-linux-deps.sh). The release workflow runs this script on hosted Ubuntu runners.

Run from the repository root.

```sh
pnpm install --frozen-lockfile
pnpm dev --zh
```

`pnpm dev` launches the client in `--live` with Cargo's incremental dev profile. The first build compiles dependencies. Later edits reuse the same build cache as `pnpm dev:gpui`, which defaults to `--demo` for isolated scenes. Use `pnpm preview` or `pnpm desktop` to run `--live` with release optimizations. The packaged client defaults to `--local`.

| Flag            | Starting state                                               |
| --------------- | ------------------------------------------------------------ |
| `--demo`        | Example projects, sessions, a slide deck and sample activity |
| `--empty`       | New session and empty project list                           |
| `--welcome`     | First-run language and setup screens                         |
| `--history`     | A long conversation                                          |
| `--permissions` | Pending approvals                                            |
| `--test-host`   | Temporary sessions on the existing TypeScript test host      |
| `--local`       | Connect once, then resume the configured local profile       |
| `--live`        | Local agents, desktop services and saved GPUI sessions       |

Combine the scene with `--en` or `--zh`, `--light` or `--dark`, `--reduce-motion` and `--size 1280x820`. The minimum window size is 640 × 600 logical pixels. Use `pnpm build:gpui` for a release build. With the default Cargo target directory the Windows binary is `native/desktop/target/release/kettu-desktop.exe`.

## Appearance and theme recovery

In a connected local window, open **Settings › Appearance › Theme** to select or configure an installed theme. The desktop loads validated colors, fonts, code highlighting, images, icons, sounds and supported control dimensions. Local changes and the theme mix are saved in the GPUI profile. **Export** creates a JSON palette with the theme’s font and code selections. Use **Save theme package** in the theme detail view to save a complete folder or ZIP with assets and valid custom CSS. Theme packages stay local.

The theme detail view previews light and dark styles independently for sessions, files and settings. Editing custom CSS validates and saves the personal stylesheet in the local profile. Wait for validation before exporting. Choosing to customize with an agent adds instructions to an unsent draft.

To return temporarily to the built-in appearance, press **Ctrl+Alt+Shift+T**, or launch with `--safe-theme` or `--safe-mode`. The recovery banner lets you restore the previous theme or keep the built-in one. Recovery requires an explicit action.

GPUI maps supported CSS variables, colors, text sizes and corner radii to native controls without executing CSS or scripts. Other valid selectors are retained for export. The theme manager identifies unsupported resources, including video, AVIF, window materials and some style tokens. Gradients use a solid fallback. Very large animations display their first frame when it can be decoded within the image budget.

## Package the desktop

Run `pnpm package:gpui` on the target computer. The first build creates `dist/Oinas-GPUI-<platform>-<arch>/` with `Oinas.exe` on Windows or `Oinas` on macOS and Linux. The command prints the actual path and uses a fresh name if that directory already exists. Copy the entire directory, including `runtime` and the license notices.

For distribution, use this packaging command. It builds against an isolated copy of Blitz with the [GPUI HTML list marker font](assets/LICENSES.txt) and checks the packaged executable for the replacement. Ordinary Cargo builds use the original development dependency.

Open **Oinas**, choose the language and select **Connect to this computer** or press Enter. The packaged client defaults to `--local`. It opens the welcome page without starting a service on first launch. Confirming the connection completes onboarding. Future launches reconnect to the configured profile automatically.

Launching directly with `--live` on a fresh, isolated profile shows the two-step welcome and agents setup, which you can continue through or skip. An existing completed profile does not repeat it. A language chosen on the welcome screen is saved in the GPUI profile, while `--en` and `--zh` apply to a single launch. `Oinas.exe --version` reports the app version and build type.

The default Windows package runs the Rust broker in the desktop process. It has no Node executable, Node adapter, N-API module or JavaScript workers. Keep the native helpers and license notices with the executable. Git, shells, agent CLIs and external MCP servers need their own runtimes. An external MCP server can use Node on a machine where its owner installed it. New SSH and WSL connections use the [Rust workspace daemon](#rust-workspace-daemon).

Run `pnpm fetch:cua-driver` before packaging to include computer use. The release installer checks for the driver and its notices. Android tools require a local Android SDK installation with Platform Tools.

The build scripts and asset compiler still use Node and pnpm. For SDK integrations and service operations that have not moved to Rust, build a separate compatibility package with `node native/desktop/package.mjs --with-node`. Its directory name ends in `-compat`. Only this variant bundles the current standalone Node executable and its license. Set `KETTU_NODE_LICENSE` to the matching local license file for offline packaging.

### Include the LAN web client

To offer the **Web client** switch under **Settings › Remote control › Direct**, build the web target from a trusted, compatible Kettu upstream tree with `pnpm exec vite build -c vite.web.config.mts` in that tree. Import the result from this repository's root before starting GPUI or packaging it.

```sh
node native/desktop/preview/package-web.mjs /path/to/Kettu/out/web
```

The import copies the browser assets and their notices to `out/desktop-web`. It refuses links and an existing nonempty destination. To replace an earlier build, move the previous `out/desktop-web` aside first. The package copies this directory into `runtime/web`. A fresh checkout without those files can still pair native clients and reports the web client as unavailable.

Serving the page requires explicit confirmation on the hosting computer. Start remote access, enable direct connections, then turn on the web client. The hosting profile records this choice separately from synced preferences. Only use the HTTP page on a trusted network. Loading it gives a visitor the pairing page and confers no access to sessions. Each new browser must pair with the host. Turning off the page stops new page loads. Revoke a paired device separately to end its access.

## Work with a local agent

Install and sign in to the agent's CLI first. Run `pnpm dev --zh` or `pnpm dev --en` at the repository root. Local live sessions use the Rust broker. For an explicit development run with the older service available, use `cargo run --locked --features compat-host -- --live` in `native/desktop` after preparing the desktop helpers.

1. Start from a new session to resume recent work from the start list, or open a local folder from **Projects** or the project picker. You can pick a folder while the app detects agents and optionally isolate the session in a Git worktree. The last folder you pick takes precedence over session restore. Pin or group projects from the sidebar menu to organize your workspace. Project pins and session pins are saved separately.
2. Open the model menu in the composer. Click an agent on the left to preview its models, then select a model to switch agents or press Esc to keep the current one. Lists with more than six models include a search field, where the arrow keys and Enter pick a result. Check the permission mode before sending, or press `Shift+Tab` to cycle non-destructive modes without landing on Full access unexpectedly. The agent can run commands, change files and use your account according to those permissions, and Full access can skip approval prompts.
3. Type `/` for slash commands, including local `/btw` for side chat and `/swarm board` for the Swarm panel. Type `@` to find a project file or folder, using the arrow keys with `Tab` or `Enter` to step into folders or insert a path. Press `Up` or `Down` at the start or end of the composer to recall earlier prompts in the active session while keeping your unsent draft.
4. Add files or a project folder, or paste an image to send attachments. Answer approvals, questions, decisions, structured MCP forms, review cards and declarative GenUI cards inline. Stop cancels the current turn, and switching chats leaves it running on the host.
   - URL authorization cards show only the site origin. Approving once in a local `--live` session attempts to open a validated safe URL in your system browser, while remote, unsupported or unsafe requests can still be declined.
   - Declarative GenUI cards render fields, tabs, tables and charts inline and update `visibleWhen` conditions as you edit the draft.
   - Under **Settings > Conversation > Reply cards**, choose **Auto**, **When asked** or **Off**. Complete top-level `openui` fences in assistant Markdown render as native GPUI views. Choose **Source** to inspect the program or **Off** to read it as text. Search, copy and export use the original source. Legacy `ui` fences are ordinary code blocks.
   - OpenUI runs offline. Cards cannot fetch data, images or maps. A request to send an answer shows a preview. Confirm to send it to the same session without replacing the composer draft.
   - Open an HTML GenUI card manually in a local live session. Windows embeds the offline WebView2 surface in the conversation. On macOS and Linux, a separate WebKit window opens. Save, submit and done go directly to the pending request. If the view cannot open, use the text fallback and dismiss button.
5. Click workspace links in Markdown (`path`, `path:line` or `file://` links inside the session workspace) to open that file and line. For links in agent replies, choose the system browser or **Ask** under **Settings › Browser**. You can require confirmation on first visits, remember a site in the prompt or remove its saved choice later. The local profile keeps up to 200 first-visit markers as host and site digests. **Clear browsing data** removes those markers after confirmation, keeping your saved choices and system browser data intact. Fetching a text summary from the prompt contacts the site. Expand turn change rows to inspect patches or open live working diffs in the **Diff** or **Git** panel.
6. Use `Ctrl+J` or `/btw` for a side question on supported agents and **Requests** for recent model and token summaries. You can quote or fork a reply, rewind to an earlier prompt, preview and undo a turn's file edits, hand off a session, or edit and undo queued prompts.
7. Page back through long conversations, use `Ctrl+F` to search loaded messages and older history, read the loaded message outline (`Ctrl+Shift+J`), or press `Ctrl+K` to search saved conversations and connected workbench resources. Split panes keep their ratios and focus, and `Ctrl+W` closes within the active panel or bottom terminal area first before closing a parent tab.
8. Rename, pin and archive sessions from the sidebar, or restore them from **Archived sessions**. Returned plain-text drafts from failed turns or closed windows can be previewed, restored or dismissed one by one without touching multi-part or media drafts on the host. Reconnecting never repeats a prompt. **Retry failed turn** explicitly reruns a failed turn.

You can keep the installed app open while running `pnpm dev`. The packaged app uses `%APPDATA%\Oinas`. Source builds (`pnpm dev`, `pnpm desktop`, and `pnpm dev:gpui --live`) use `%APPDATA%\Oinas Dev`. Both builds use the agent's normal CLI authentication.

For additional worktrees, set `KETTU_GPUI_DATA_DIR` to a different absolute **parent** directory per launch. This overrides either default and selects `<parent>\Oinas`. Only one host can write to each profile. To reopen the same profile after closing its window, wait for its host to finish shutting down.

On Windows the development commands run a copy of the executable so Cargo can rebuild while the window is open. To try the rebuilt client, close the previous development window and launch it again. The packaged app can stay open throughout.

Attach up to 20 items by dropping them into a conversation, choosing them from the composer or pasting them from the clipboard. Local sessions reference ordinary files and folders by path, including items outside the project and in sessions without a project. External paths use one-time host grants. Keep the originals available until the agent has read them. The agent receives embedded media when supported and a file link otherwise. Local side chat accepts up to 10 items and sends non-image files as file links in the question.

Images and file copies have a 20 MiB combined limit. Each processed image must fit in 3.75 MiB. Pasted or resized images and local files copied to a remote session share a 3.75 MiB transfer budget. Local folders cannot be copied to a remote session. A queued message with attachments needs its original draft for editing, though you can still send or remove it after a restart. Simple text messages remain editable.

Plain-text drafts and manual stashes for established sessions follow the **Restore last session** preference. When enabled, ordinary composer text is stored in plain text inside the isolated GPUI profile and never sent automatically. Detected sensitive content, slash commands and attachments are skipped, though detection cannot catch every secret, so avoid typing keys or tokens into drafts. Turning that preference off clears only those saved draft and stash copies on disk. Unsent new-session drafts, attachments and side questions stay in memory, and quitting with a draft prompts for confirmation.

**Settings › Notifications** lets you choose when each event raises a system notification, pick or mute its sound, preview the sound and send a test notification. On Windows, the selected theme or sound mix can supply WAV, MP3, Ogg Vorbis, M4A or FLAC clips up to 2 MiB and 15 seconds. A muted event stays silent. If a clip cannot play, Oinas reports the problem and tries the built-in sound. The operating system must allow notifications. Opening an approval or pairing notification takes you to Oinas to review the request. While the window is active, alerts from other local sessions or workflow tasks share a six-second notification. **Open** goes to the most recent available item. Switching hosts invalidates previous notification links. Preview scenes keep system notifications off. Raw provider logs remain outside `--live`. The capture suites refuse `--live` and `--local` to keep private conversations out of test output.

### Desktop services

Start `pnpm dev` from the repository root. Open **Overview**, **Artifacts**, **Routines**, **Marketplace**, **Bots**, **Remote Desktop**, **Usage** or **Settings** from the sidebar. Inside a local project or session worktree, use the sidebar menu or right-hand panel for **Files**, **Git**, **Diff**, **Terminal**, **Board**, **Artifacts**, **Deck**, **Devices** and **Swarm**. Project tools work before you send a message to an agent.

- **Overview and Tasks** show pending inbox items and active workflow tasks, retaining task drafts per step and round.
- **Board and Swarm** inspect a session's background processes (logs, output, confirmed stop and an optional floating board, off by default) and live swarm activity.
- **Marketplace** searches the public catalog and installed items. Open a listing to review, install or manage a skill, MCP server or workflow. Themes and Bot avatar packs are excluded from the desktop Marketplace.
- **MCP** accepts server URLs, commands and pasted configuration. You can import an existing client configuration, switch a server on or off directly, inspect its running instances and tools, sign in and review tool changes. Servers may run local programs or contact remote endpoints.
- **Bots** manages roles, agents, permissions, chats and work requests. Configure connections from the Bot and choose which system notices to forward under Notifications.
- **Workflows** opens the workflow library to edit YAML and review workflow drafts before running.
- **File previews** keep the quick waveform, video details and extracted PDF text. Use **Open player** for playback and seeking in supported project audio and video files up to 128 MiB. **View PDF pages** renders the original layout and scans up to 25 MB, one page at a time. The viewer receives verified file bytes from the host and runs offline. It uses WebView2 inside the Files pane on Windows. Codec support depends on the system runtime. Press Enter on a focused embedded view to enter it and F6 to return to the workbench.
- **HTML files** open in the editor. Choose **Preview** to render the current text, including unsaved changes, with [gpui-html](https://github.com/Ariember/gpui-html). This mode accepts up to 2 MiB of HTML and uses embedded resources only. **Open in browser** opens the saved file.
- **Artifacts** opens a searchable gallery with previews, filters, sorting, multi-select and import. Choose a card to view, comment on or edit the artifact. The title menu switches between artifacts in the same project. The back arrow returns to the gallery. On Windows, **View** renders supported single-file HTML pages up to 512 KiB directly in GPUI. Browser APIs, external scripts, modules, comments and editing use WebView2. For web pages, the bottom controls change the viewport and zoom. Press F6 to return focus from WebView2 to the workbench. The **More** menu also offers the native reader and a separate preview window for supported artifacts.
- **JavaScript in native previews** starts disabled. Choose **Trust & run** only for a version you trust. The separate QuickJS process supports simple inline scripts, including click and input listeners, text and class changes, promises and timers. It provides no security sandbox guarantee. **Stop JavaScript** restores the original snapshot. Leaving the preview or changing the source discards the grant and any script state. A script failure shows a diagnostic and returns to the static page. For Windows artifacts that need additional browser features, select **Use WebView2**.
- The native reader opens raster images (`images/*.png|jpg|jpeg|gif`, static frames up to 4 MiB) in a lightbox. You can review open and resolved comments, present slides or preview them in the local **Deck** side panel. Artifacts also supports single-file export (`docx`, `md`, `pptx`, `xlsx`, `csv`, plus `svg` and `mmd` for diagrams, up to 6 MiB per file) and detaching sync without deleting local files.
- **Files** searches, creates, renames and edits text files up to 1 MiB across multiple tabs with version-checked saves (`Ctrl+S`), conflict confirmation that keeps your draft and Markdown preview. On local workspaces it supports confirmed move-to-system-trash (failures never escalate to permanent deletion), separate confirmed permanent deletion and revealing paths in the system file manager, while remote workspaces restrict trash and file-manager reveal.
- **Git and Diff** show working changes, commit history, incoming changes, branches and worktree setup logs. Select an authorized sub-repository to review and change it independently. GitHub pull requests use local `gh` and GitLab merge requests use `glab`. The GitHub creation form indicates when submitting will also push the branch.
- **Terminal** runs a real local shell in the project or worktree directory with split, rename, search (`Ctrl+F`) and stop. Local terminals also support confirmed execution of code blocks from completed assistant messages (with optional agent notification) and agent-control actions (**take over**, **hand back** and **revoke access**). Restarting never replays earlier commands or sessions.
- **Bottom terminal dock** opens from the **Terminal** tab menu (**Move to bottom**), returns via **Move to side panel** and resizes from its top edge without restarting the PTY. Live profiles remember dock placement and height, while each session keeps its own open state during the current run.
- **Dock width behavior** falls back to the side panel below 760 logical pixels, may let a side panel cover the chat at medium widths, and pairs the bottom terminal with **Files** or **Git** on wide windows.
- **Devices** (compatibility package) opens only in started local sessions (unavailable remotely), scans local Android and iOS simulators, emulators and USB devices only when you ask, attaches a selected device with confirmation, shows on-demand static PNG screenshots (manual refresh, not H.264 video), sends bounded tap, text and hardware-button inputs and manages user and agent control handoff.
- **Remote control** is available in **Settings › Remote control**. Open **Remote Desktop** to view another computer. Connections start only on explicit user action.
  - **Settings for** selects an online computer for the middle group of settings pages. The window keeps its local appearance, notifications and keyboard shortcuts. Search on that computer can locate agents and applications already loaded on the current page. Disabling an agent with active turns requires confirmation. If the count changes, review the new count before continuing.
  - Remote edits include the default agent, agent availability, memory, workflow suggestions and individual app permission removals. Remote access, shell selection and some advanced options are read-only here. Change them on the selected computer. Reconnecting invalidates the previous selection's pending edits.
  - **Outbound remote hosts** pair via pairing link, confirmed SSH deployment or opt-in official-relay discovery under the signed-in account. Outbound P2P reuses optional `node-datachannel` when available, with no STUN, TURN or relay registration guarantee unless a signed region list is configured.
  - **Find computers on your account** uses a separate, short-lived relay credential. Enable Kettu cloud and sign in under **Settings › Account**, then opt in to discovery. Signing out, disabling cloud or exiting releases the credential.
  - **Browse files** opens the directories offered by an online paired computer. Preview and edit supported text, create folders, rename items or move them to trash after confirmation. Send a file or download a file or zipped folder up to 1 GiB over the data lane. Transfers require confirmation, retain existing files and stop when the connection changes.
  - **Remote workspace windows** allow whitelisted session, project, files, Git, review, search and authorized terminal operations. Remote **Diff** uses authorized Git. Remote **Terminal** requires explicit remote-host authorization, clears its screen on revocation with a manual refresh, and never falls back to a local PTY. Remote workspaces exclude **Deck**, **Devices**, local-disk attachments, system trash and file-manager reveal.
  - **Remote Desktop viewer** connects to an online paired host over the binary data lane and respects relay restrictions.
  - **Remote access** is off by default and remembers your choice across launches. To connect a phone, sign in to the same Kettu account on both devices. On the computer, enable remote access, a Kettu relay and **Let devices on your account find this computer**. On the phone, open **Add Computer** and select this computer. Compare the six digits shown on both screens and confirm on both devices. Reject any unexpected request or mismatched code. You can withdraw approval while waiting for the phone.
  - **Add device** also offers a QR code and an invitation link. The optional short code sends the invitation to Kettu's account service and requires cloud access. Each invitation lasts up to five minutes and pairs one device.
  - **Connectivity** supports direct TCP over LAN or VPN, extra direct addresses, the free sponsored relay pool after sign-in, premium regions for eligible accounts and private relays added with a relay link. Test latency, drag rows or use the arrows to change priority, and turn off individual routes. The computer name, port, discovery, sleep and relay preferences persist. Access keys stay in protected host storage.
  - **Paired devices** opens the device's name, connection history and removal action. Devices expire after 90 days of inactivity. Review file inbox and port forwarding permissions on the hosting computer. Resetting access removes incoming pairings and preserves connections to other computers. Pairing grants no inbound terminal, administrative RPC or reverse control.
  - **Per-session desktop sharing** requires separate authorization and a direct connection, an eligible premium relay or a private relay. The main and sponsored relays cannot carry desktop video. Sharing resets on restart. It requires confirmation, OS permissions and an officially signed Remote Desktop component (no dev or environment overrides and no auto-download), shows a global indicator and stops immediately on Stop or exit.
- **Usage** shows host totals and limits and can scan local logs with your permission. **Account** manages Kettu cloud services, sign-in, plan, storage and connected devices when available. Local CLI sign-in is independent. Signing out ends the Kettu account session on this computer.
- **Cloud sync** under **Settings › Account** can use Kettu Cloud with a signed-in account or a configured self-hosted relay with storage support. This computer keeps separate keys, permissions, sync history and snapshots for each account and destination. Self-hosted destinations can also use a local profile with Kettu Cloud off.
  - Sync starts off. On the first device, review the selected desktop preferences, cross-device preferences and available themes. Confirm to create a protected key for the empty vault and start one sync. You can also create only the key. Copying the recovery code requires a separate confirmation. Turning on the main switch runs one sync. **Sync now** starts another.
  - Select desktop or cross-device preferences and choose whether to include app icon and sidebar layout, usage display and terminal font size. Theme selection and mix also require the **Themes** domain. A computer that lacks a selected theme preserves the other device’s choice.
  - Choose themes, Skills, MCP server configuration, workflows, slash commands and roles, memory, host and relay preferences, or project and board metadata. Optional domains include Bot personas, routine templates, SSH bookmarks and model provider definitions. Bot backup mode keeps new copies inactive. Leaving backup mode checks Bot data again. Taking over a backed-up Bot requires confirmation, then opens a separate review before publishing ownership.
  - Review workspace uploads, downloads and removals before applying them. The executable configuration switch can require local approval of imported MCP commands and workflows. The switch starts off on new profiles. Older grants retain their approval requirement. When both copies changed, choose which to keep. **Compare** reads workflow, command or role previews only when requested. Each side shows up to 24 lines or 1 KiB and hides text that may contain credentials. Closing the dialog discards the previews. Review the next upload after keeping a local edit. Local snapshot recovery leaves the cloud vault unchanged. Snapshots exclude credentials and sessions.
  - Credential sync is a separate opt-in. It uses the encrypted stores on this computer for provider keys, MCP inputs and sign-ins, agent environment variables, Bot credentials, managed SSH credentials, private relay keys and the Cloudflare token. An unreadable store cannot authorize deletion. The device identity and backup encryption key remain local.
  - A new computer can request a key from a paired computer on the same account over the encrypted data lane. Enable sync on the source first. New profiles trust paired desktops that present the same account by default. Turn off automatic trust to compare the six digits on both screens and approve each transfer. A changed connection or expired confirmation requires a fresh request.
  - With **Relay push** enabled under **Remote control**, a notice from a paired computer can start a sync for enabled domains on the same account. Notices carry group and revision metadata. Values come from the encrypted vault. Restarting restores the listener without polling the cloud.
  - Keep the recovery code safe. Copying the code writes it to the system clipboard. Device identity keys stay on this computer.
  - **Reset cloud vault** permanently clears the selected vault and invalidates its old recovery codes. The second confirmation checks the account, destination, local key and vault state again. A successful reset turns off sync and removes this vault’s local key. Ordinary local settings, files and other destinations stay intact. A lost response leaves sync paused without automatically resending the request.
- **Settings** manages GPUI preferences, agent install, update and cancel tasks, roles, memory and local permissions.
  - **Browser** shows installed Chromium browsers and connected extension profiles. **Register host** installs the bundled Native Messaging helper for the current OS user and enables the listener in this GPUI profile. A second desktop cannot take over an active connector. You can ping an extension or choose a default profile. Offline extensions can check for updates and download an archive to Downloads. Extract the archive and reload it from the browser's own extensions page.
  - **Chrome direct** tests the browser's local version endpoint after you enable remote debugging in Chrome and approve its connection prompt. Disconnect from the same page. These settings do not import browser sessions or open a side browser.
  - **General** controls startup, session restore, background operation and quit prompts. Login startup requires the installed app and a regular local profile. On Windows, closing a background-enabled window keeps it accessible from the notification area or taskbar. To quit by keyboard, press Ctrl+Q twice within two seconds. Unsaved work and enabled running-task warnings still prompt before exit. New local profiles require opt-in for resuming work after an update. Resumption requires an installer-provided restart record.
  - **Conversation** enables **Suggest the next message** by default, including for existing local profiles on upgrade. After a reply, press Tab in the empty composer to insert a suggestion for editing. Turn this option off to keep suggestions disabled across restarts.
  - Generated session titles, title translation and automatic continuation after a usage limit resets remain off by default in new local profiles.
  - **Permissions** manages project and artifact consents, long-term site permissions and computer control. Computer control needs a verified local Cua driver. Review the stop shortcut and remove saved app permissions here. Site permissions are separate from remembered choices for opening external links.
  - **Model providers** manages discovered and custom providers, confirmed bindings and routing, probes, model sync and encrypted credentials. Installing or cancelling the officially signed protocol-conversion bridge uses its own confirmation, separate from enabling conversion.
  - **Developer tools** controls terminal and Git preferences, worktree locations and managed SSH servers. Import `~/.ssh/config` on request or review pasted CSV rows before saving. Group servers, choose a jump host and edit credentials. Review a changed host fingerprint against a trusted source before replacing the saved key. Managed keys, passwords and saved passphrases require system encryption. A local key file remains on disk. SSH Agent can use the system agent, 1Password or a local socket with an optional public key filter.
  - **Advanced** manages proxies, logs and problem reports. The built-in browser preference does not change the system browser. A diagnostic recording includes service activity for up to 30 minutes. You can review an archive and save a new ZIP file. Adding session details, recent message text or a screenshot restricts the archive to local saving. On Windows, capturing the current Oinas window requires confirmation and a preview. Submitting a report without those attachments requires a signed-in account, cloud services, review and separate confirmation.
  - **Updates** checks the desktop app against `Ariember/Oinas` GitHub Releases (verifying downloaded installers against `sha256sums.txt` before launching or revealing them), as well as agent tools and extensions. A new, empty local profile allows automatic updates for eligible extensions. An existing profile keeps its choice. If it has no preference for extension updates, the switch stays off. Eligible remote hosts expose separate client and harness update actions. Release builds can automatically update eligible legacy SSH daemons when enabled under Remote control. Rebuild the [Rust workspace daemon](#rust-workspace-daemon) on the target to update it. The automatic update service checks host identity, busy work and update eligibility. Failed attempts stop until the desktop version changes or you turn automatic updates off and on again. Development builds skip automatic SSH daemon updates and open releases in link mode.
  - **Storage** lets you search archived sessions, filter by project or agent and group by date or project. Expand archived projects, read conversations, and select sessions to restore or delete. The read-only view shows message text and tool titles. Deleting sessions or removing a project requires a fresh confirmation. Removing a project leaves its folder and files on disk.
  - **Storage cleanup** scans the isolated profile. Review and confirm the selected categories to remove caches and rotated GPUI logs or rebuild the search index through its active worker. The service checks the scan again before cleanup. Conversation history, the active journal and update packages are protected from cleanup.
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

The sample and test-host scenes leave saved sessions, credentials and the live profile alone. Settings changes in those scenes last only for the current run. In `--live`, the host saves supported preferences in `settings.json` inside the GPUI profile. Open **Browser** from the side panel of a started local chat. User-entered HTTP(S) pages stay private until shared. Ordinary web links open in your system browser. HTML GenUI cards require an explicit open in local live sessions. Other modes and failures keep the text fallback and dismiss action. Remote workspaces keep **Deck**, **Devices**, local-disk attachments, system trash, file-manager reveal and local PTY fallback unavailable.

[build.rs](./build.rs) and [assets.mjs](./assets.mjs) compile the existing font files, icon paths, translations, shortcut definitions and light and dark color tokens into the executable. GPUI uses native font rasterization and platform fallback fonts. Check line wrapping and UI scale on the target display.

## Verify

From the repository root, run `pnpm test:gpui` for Rust tests, the isolated test host and the live adapter contract against a simulated host port. This requires no agent credentials.

The Windows development launcher uses PowerShell 7 to keep the Cargo output writable. The launcher and packaged builds place a matching `gpui-html-script-host` beside the desktop executable. For direct Cargo runs, use `node preview/prepare-html.mjs debug` from `native/desktop` first (or `release` for optimized builds). To exercise real QuickJS interactions in the in-memory workbench, run `node preview/prepare-html.mjs test` followed by `cargo test --locked --features visual-tests --bin kettu-desktop -- trusted_html_ --ignored --test-threads=1`.

On Windows with the Evergreen WebView2 Runtime installed, run `cargo test --locked --bin kettu-desktop -- hidden_webview2_ webview2_large_3mb_page_roundtrip builtin_browser_webview2_ --ignored --test-threads=1` from `native/desktop` to check actual offline pages and [the local browser](../../docs/gpui-desktop.md#local-browser-panel). These fixtures use the loopback interface and do not start an agent.

The desktop and `kettu-remote` link [the Rust host kernel](../host-kernel) directly. The standalone Node daemon, compatibility package, Vitest and isolated TypeScript test host use the N-API module built from the same kernel.

In local `--live` sessions the Rust broker holds the profile lock. It serves the catalog, saved conversations, file edits across registered roots, terminals, local search, usage, common preferences, stored artifacts and worktree inspection. It delivers reminders and tracks the next routine deadline. In the default build, an unsupported request returns an error to its caller. Automatic handoff to a Node service is available only in the compatibility build.

### Native turns and background work

- Claude Code uses [claude-agent-sdk-stdio](https://github.com/Ariember/claude-agent-sdk-rs) with a separately installed, signed-in Claude CLI. The native broker supports streaming, approvals, cancellation, model selection and resuming saved CLI sessions. It enables the CLI's user settings and passes approved MCP servers explicitly. DeepSeek Harness and ZCode have no native SDK support yet. Their existing integrations require the compatibility build.
- Codex, Pi, OpenCode and compatible ACP clients including Antigravity can run through their own CLI or server. Pi needs an extension-capable CLI.
- The broker routes MCP over stdio, Streamable HTTP and legacy SSE. OAuth credentials stay with the host. Sign in through the Marketplace. A required workflow server without a valid grant blocks the step. Command servers can run per session, per folder or across the profile. Sharing a process keeps each caller's tool grants separate.
- Interactive turns use private loopback MCP endpoints. Tool grants depend on the agent, its permission mode and the current profile. Supported tools include the integrated browser, terminal, window operations, Android devices, selected settings and extension controls, sessions, plans, artifacts, skills and memory. Some tools also require one-time approval. Global memory proposals can be reviewed in the transcript. Undo checks the current revision and keeps up to 500 records for 30 days across restarts.
- Workflow steps load declared MCP and skill dependencies, report results and recover supported runs after restart. The scheduler tracks permission waits, retries, cancellation and routine history. A routine needs a CLI that can enforce its permission policy. An opted-in project routine may run one linked child at a time with the same agent and permissions. Bot channel delivery still requires the compatibility service.
- Webhooks can use official and previously configured private relays. The broker checks current Bot grants and dispatches compatible local agent jobs. Signed HTTP callbacks run outside the broker. Pending calls cannot inherit a changed callback destination or an elevated grant.
- Official account sync supports key initialization, encrypted preference groups, conflict review and backup rotation. Unsupported workspace collections report a sync error. Check the selected domains before enabling sync.
- With local CLI control enabled, the native MCP bridge can query `agents status` and `agents list` without a Node client. Other CLI session operations require the compatibility service. External MCP clients can use stdio or HTTP when enabled. They receive six read-only guide, settings and server lookup tools at most, subject to the current grants.
- To use saved credentials on an existing SSH computer, disconnect it and choose a trusted server under SSH sign-in in the computer details. The user, hostname and port must match. Confirm the selection and reconnect. Choose OpenSSH to remove the binding.
- Connected SSH and WSL hosts support remote approvals and selected file operations, including locally authorized uploads. Full-access interactive turns can start linked or detached remote sessions, send attributed follow-ups, read bounded history and receive completion reports. A connection change invalidates stale requests. Remote authorization links remain subject to the original host's policy.

### Rust workspace daemon

On each Linux or macOS SSH host or WSL distribution, build from the matching checkout with the Rust toolchain pinned in `native/host-kernel`. Run these commands on the target.

```sh
cd native/host-kernel
cargo install --locked --path core --features desktop --bin kettu-remote --root "$HOME/.local"
```

Add the SSH host or WSL distribution from the desktop. The setup command looks for `~/.local/bin/kettu-remote` or a copy on the target's PATH. It starts a loopback listener, registers the desktop's public key and verifies the encrypted connection before saving the host. Reconnection checks the pinned identity. Existing pairings keep their saved identity and transport. A new daemon has its own profile and requires separate pairing.

The daemon stores its identity, device grants and workspace profile under `~/.local/share/kettu-remote`. Set `KETTU_REMOTE_DATA_DIR` to a private absolute directory in the target's shell environment to relocate it. Run `kettu-remote status` to check the listener, `kettu-remote serve` to run it in the foreground or `kettu-remote revoke <device-id>` to revoke one desktop. The daemon supports projects, text conversations, approvals, history and selected file and Git operations. It does not advertise terminal access or a separate data channel.

### Git and profile ownership

The Rust broker also handles Git while it owns the profile. It binds a view to the workspace, repository and version shown in the pane. Only compatibility builds can hand off unsupported configurations before a write. The broker never replays a dispatched write. For `commitMessage` and `prDraft`, Rust prepares the selected changes or branch comparison and the configured agent generates the text.

Run `cargo test --locked -p kettu-host-core --features desktop --lib desktop::git::` in `native/host-kernel` to exercise the native Git service. In `native/desktop`, use `cargo test --locked --bin kettu-desktop -- host::transport::broker:: --test-threads=1` for the broker and `node preview/live-git.test.mjs` and `node preview/live-git-pr.test.mjs` for the adapter. Tests that exercise handoff to a development service require `--features compat-host` and an explicit ignored test name. To verify the native CLI across restarts, set `KETTU_TEST_BRIDGE` to the absolute path of the compiled Rust helper and run `cargo test --locked --features bundled-host --bin kettu-desktop -- native_bridge_and_broker_discover_agents_across_restart --ignored`.

The kernel discovers executables and repositories, runs Git and related commands, and parses history and status. It schedules multi-repository worktree creation, recreation and removal in nesting order. On failure it checks which registrations and branches belong to the attempt before rolling them back. The host supplies the Git environment, shared command capacity and shutdown signal, and keeps status scans in their own pool.

Rust watches directories, checks file versions, applies and rolls back turn edits and publishes file exports atomically. It handles uploads, copies, moves, chunked transfers, streaming ZIP and ZIP64 archives and TAR decoding. Local terminals use ConPTY on Windows and POSIX PTYs on Unix hosts (such as WSL or SSH remotes). Rust matches commands, checks process identity and cleans up process trees and Unix process groups. It supervises WSL commands, forwarding and keepalives, compresses remote messages, frames direct and SSH streams and supervises the system SSH client.

Rust holds the profile lock, saves state files atomically and opens SQLite connections in the host workers. It reads and writes compressed thread entries, queries sessions, compacts edits, extracts message text and builds search indexes. Search uses Unicode matching and the existing FTS5 indexes where available. The kernel also discovers usage logs, attributes and deduplicates records, aggregates costs and processes system resource samples and MCP configuration. The compatibility service retains the SDK integrations and handles settings, authorization and connection paths outside the native broker’s supported scope.

For a focused check, run `cargo test --locked` in `native/host-kernel`, then `node native/host-kernel/verify.mjs` from the repository root. The second command loads the native module in a temporary bundle and checks file conflicts, undo, streamed ZIP exports, compression compatibility, worker storage, search, directory notifications, terminal adapters and local SSH fixtures without starting an agent or contacting a remote host.

For a separate end-to-end check against the public Marketplace, run `node native/desktop/preview/live-market-online-check.mjs` from the repository root. It checks the catalog, local skills, workflows, MCP servers and persistence in an isolated profile. It requires network access and sends no agent prompts.

Two other opt-in checks start the compatibility host. Both use a temporary profile and Git repository, run a shell command and send no agent prompts. They need Git and a working local shell. See the [live acceptance checks](../../docs/gpui-desktop.md#acceptance-checks) for manual checks that use an account.

1. From the repository root, run `node native/desktop/preview/live-service-check.mjs`. It checks startup, agent detection, crash recovery, file conflicts and deletion, Git diffs, commits, branch switching, terminal output, project pins and preferences after restart. Add `--package dist/Oinas-GPUI-win32-x64-compat` to check the native executable and run the workspace checks against a relocated copy of the packaged runtime.
2. On an interactive desktop, run the following from `native/desktop`. It captures only the initial empty window, then dispatches Enter on the welcome screen to connect to the temporary host. It checks signed-out account status, usage, project pins, `@` completion, editor input and save, attachment selection, Git changes and shell output and cleanup.

```sh
cargo run --locked --features visual-tests -- --empty --check-services ../../out/gpui-workspace
```

On an interactive Windows desktop with PowerShell 7.3 or newer, run the packaged window check from the repository root. It copies the package to a disposable directory, opens the welcome screen, starts the local service and checks the project picker after restart. The check authenticates to the loopback CLI and verifies agent discovery without a desktop Node worker. Pass `-Compatibility` to check worker startup, idle exit and restart in a compatibility package. Neither path sends agent prompts.

```powershell
pwsh -NoProfile -File native/desktop/preview/windows-package.ps1 -Package dist/Oinas-GPUI-win32-x64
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
cargo run --locked --features visual-tests -- --empty --capture-pairing ../../out/gpui-pairing
```

Run `node native/desktop/preview/verify-settings.mjs` from the repository root to exercise the settings adapters with temporary profiles, simulated peers and synthetic credentials. The individual `live-hosting.test.mjs` suite also checks the direct listener over loopback, web client consent, file inbox, forwarding permissions, mobile pairing, account approval, short-code cancellation, relay changes and device revocation.

The desktop has two entry points for interactive content. Assistant Markdown mounts `gpui-intelligent-ui` in `src/thread/markdown/reply/openui.rs`. A confirmed `@ToAssistant` preview sends a new message. The `render_ui` tool uses `src/genui` for native controls. Switches use the library's controlled `Switch` directly. Adjacent choice fields share an OpenUI view. Labels and values are passed as state and host patches never trigger a preview. `CardView` reads the projected card, draft and local view state. Implement `genui::Host` to receive field changes, edit requests, local interactions and submit actions. The adapter in `src/review_live/genui_host.rs` checks the session, message anchor and review digest. It routes navigation to `ViewState` and sends validated submissions through the existing review service. HTML stays in the isolated WebView surface.

To explore native OpenUI replies, run the following from `native/desktop`. Each sidebar session contains an offline example. Add `--capture-suite ../../out/gpui-visual/cards` to capture the views and exercise source switching and reply cancellation.

```sh
cargo run --locked --features visual-tests -- --reply-cards --zh --light --size 1190x840
```

Each run stores the GPUI window's own frames in a fresh directory under `out/gpui-visual/`. The full suite dispatches events to that window, checks the resulting state, exercises side questions, panel selection and tab management, and tests workflow YAML with the existing host parser. Compare captures with reference images at the same logical size, display scale and language.

To check a pair of actual window captures, use `cargo run --locked --example compare -- reference.png gpui.png` from this directory. Supply 8-bit PNGs of the same scene, cropped to the same client area with matching display scale. The tool prints JSON with the image dimensions and counts mismatched RGB pixels, mismatched alpha values and pixels where at least one RGB channel differs by 32 or more. It aligns the top left corners and reports unmatched edges separately, without resizing. The example exits with 0 for identical images, 1 for any difference including size and 2 for invalid input. Inspect differences in antialiasing, timing and sample data separately from layout changes.

On Windows, run `pwsh -NoProfile -File native/desktop/preview/windows-uia.ps1` from the repository root to exercise the accessible tree in a debug build. The script connects Windows UI Automation only to its own test window and starts an isolated 40-tool session. The normal streaming benchmark runs separately. The search test checks that accessibility stays active as it expands a tool result below the sticky header. Duplicate accessibility nodes fail the debug run.

The host run writes `host/metrics.json`. It cancels one reply after exercising the queue. During a second 120 KiB reply it scrolls back to the first section, resumes following the new text and verifies the final length and section order. While following the tail, GPUI can reuse the height of completed Markdown blocks above the viewport. The `reusedBlocks` count is a sample before cancellation. Scrolling away from the tail, selecting text and activating the accessibility tree restore the full set of blocks.

On Windows the ordinary captures open without taking foreground focus. Host benchmarks request foreground focus for frame timing. `activeAtStart` and `activeAtEnd` report window activation at the boundaries of the typing interval. Check each histogram's sample count. When the window is inactive or throttled, presentation timing may be unavailable.

The `typedKeyToPaint` measurement starts before a simulated keystroke and ends in the GPUI paint pass containing the updated draft. GPUI's separate `inputToPresent` profiler can have fewer samples when text is committed after dispatch. The approval and cancellation measurements include the host round trip and polling interval. These measurements exclude physical display latency.

A passing run checks interactions and data integrity with local or fixture data. Automated checks exercised so far have run on Windows only, covering packaging, visual suites, Windows local loopback dual-profile direct-connection pairing, project listing and revocation, and local real-paired desktop sharing acceptance checks over both simulated helper-bridge paths with synthetic frames and input.

Cross-machine connections, actual OS input injection, real iOS/mobile device control, real third-party login, live cloud sign-in and sync, paid provider calls, visual parity with reference frames, hardware IME composition and candidate placement, assistive technology and platform window controls still require separate real-machine verification. The unpacked build has no installer, update channel or automatic migration of an older desktop profile.
