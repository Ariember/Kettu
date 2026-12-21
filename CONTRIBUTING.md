# Contributing to Kettu

[简体中文](./CONTRIBUTING.zh-CN.md)

## Working in this fork

Use `main` for all development, commits, pull requests and releases, including Rust and GPUI. The former `rust` migration branch is retired. See [Run from source](#run-from-source) and [AGENTS.md](./AGENTS.md) for local checks.

### Desktop releases

1. Push the tested commit to `main`. Open [Actions → Release](https://github.com/Ariember/Kettu/actions/workflows/release.yml), select **Run workflow** and choose `main`.
2. Enter a new `version` such as `1.2.3`. The workflow sets the version in the build checkout and targets that commit with `v1.2.3`. Leave it empty with `publish` unchecked to test the build and download the run's artifacts.
3. Choose `target`. The default is `win32-x64`. Select another platform and architecture or `all` for all six desktop archives. Choose `stable` or `beta` (prerelease) and optionally fill in `notes`.
4. Run the workflow. By default, review the archives and `sha256sums.txt` in the [release draft](https://github.com/Ariember/Kettu/releases), then select **Publish release**. Check `publish` when starting the run to publish automatically after the tests and uploads succeed.

You can rerun a draft with the same targets. A run stops if the tag exists or the draft contains unexpected assets. Use a new version for a published fix.

Desktop archives are unsigned and use the workflow's built-in GitHub token. Only `full-signed` adds daemon packages, the protocol bridge and signed update files. It requires `UPDATE_SIGNING_KEY` matching the trusted release key. Desktop-only releases skip the daemon image.

## Contributing upstream

The following issue, `dev` branch, review and CLA instructions apply only to [KettuAI/Kettu](https://github.com/KettuAI/Kettu).

Starting with v0.2, Kettu welcomes community pull requests alongside bug reports and feature ideas. Every pull request is reviewed and approved by the maintainer (`@Amigoer`) before merge.

- **Bugs and ideas**: open an issue through the [issue forms](https://github.com/KettuAI/Kettu/issues/new/choose), in any language. A screenshot helps.
- **Security problems**: follow [SECURITY.md](./SECURITY.md); never post them in a public issue or pull request.
- **Code of conduct**: all community spaces follow the [KettuAI Code of Conduct](https://github.com/KettuAI/.github/blob/main/CODE_OF_CONDUCT.md).

### What pull requests are welcome

- **Bug fixes, cross-platform fixes (Windows / Linux / macOS), and documentation improvements**: welcome directly, linked to an issue when one exists.
- **Features, UI changes, architecture changes, or new dependencies**: **open or join an issue first** (or claim an issue labeled `good first issue` / `help wanted`) and wait for maintainer confirmation before writing code. Large unaligned pull requests or broad unsolicited refactors may be closed without merge.

### Pull request workflow

1. Fork KettuAI/Kettu and branch from upstream **`dev`**.
2. Keep changes focused on one issue and follow the engineering, UI stack, and security rules in [AGENTS.md](./AGENTS.md).
3. Run the local checks before marking the PR ready for review:

   ```bash
   pnpm format:check
   pnpm lint
   pnpm typecheck
   pnpm test
   ```

   For UI changes, verify both light and dark themes and attach screenshots in the PR description.

4. Open a pull request targeting **`dev`** (never `main`; `main` only receives release promotions from `dev`). Use an English Conventional Commits 1.0.0 PR title (e.g. `fix(sidebar): keep pinned group collapsed on restart`) because squash merge turns it into the commit message.
5. **Sign the CLA**: first-time contributors will receive a comment linking to the [KettuAI Contributor License Agreement (CLA)](https://github.com/KettuAI/.github/blob/main/CLA.md). Reply with the exact confirmation sentence shown in the comment to complete electronic signing once per repository.
6. **Maintainer review**: external fork CI runs after maintainer approval, and every pull request requires approval from `@Amigoer` plus green required checks before squash merge into `dev`. Pushing new commits after approval dismisses the previous approval for re-review.

### Review requirements (mandatory for community PRs)

All community and third-party pull requests must be reviewed and approved by `@Amigoer` before merging into `dev` or `main`. To make end-to-end review fast and actionable, every pull request must include:

1. **UI changes — Before & After comparison required**: attach clear **Before and After screenshots** (or a short screen recording), covering both light and dark themes where applicable. Pull requests that change UI without Before/After visual comparison cannot be reviewed.
2. **Logic or behavior changes — explain how it works**: clearly describe the root cause or goal, **how the change is implemented**, key edge cases, and **how you verified the end-to-end result**.

### AI-assisted contributions

You are welcome to use Kettu or any coding assistant while working on a contribution, provided that:

- You personally read, understand, and test every line of your diff before opening a pull request.
- Unverified, noisy, or bulk-generated pull requests that ignore repository conventions will be closed.
- Keep commit messages, PR descriptions, and code comments concise, factual, and free of tool-generated attribution trailers.

### Licensing, dependencies, and trademarks

- **License & CLA**: this repository is licensed under [AGPL-3.0](./LICENSE) with the [additional permission](./LICENSE-EXCEPTION) for affectUI (`packages/plugin-api` is under [MIT](./packages/plugin-api/LICENSE)). Contributors retain copyright to their work and grant the rights described in the [KettuAI CLA](https://github.com/KettuAI/.github/blob/main/CLA.md).
- **Third-party code & dependencies**: never add a third-party dependency without maintainer approval in an issue first. Only permissive commercial-compatible licenses (MIT, Apache-2.0, BSD, ISC) are accepted for new dependencies or adapted code; never copy GPL/AGPL or unlicensed code from external projects.
- **Trademarks**: the Kettu name, logo, and official brand assets belong to KettuAI. Redistributed or modified builds must not impersonate official Kettu releases.

## Run from source

Install Node.js 22.13 or newer, pnpm 10 and the [Rust toolchain and native prerequisites](./native/desktop/README.md).

```bash
pnpm install
pnpm dev
```

`pnpm dev` starts the Rust and GPUI desktop with local services. It uses Cargo's incremental dev profile and shares build artifacts with `pnpm dev:gpui`. Use `pnpm preview` to check release performance. Set `KETTU_GPUI_DATA_DIR` to an absolute parent directory to isolate the `Kettu GPUI Dev` profile for each worktree. The host uses the local CLI's existing authentication.

Use `pnpm dev:gpui --demo` for an offline workbench and `pnpm dev:gpui --test-host` for scripted interactions. See the [native desktop guide](./native/desktop/README.md) for live sessions, testing and packaging.

Computer use runs Cua Driver's `cua-driver` program, which is not an npm package: `pnpm fetch:cua-driver` downloads the pinned release for your platform into `resources/cua-driver/` and checks its SHA-256. Without it, Settings › Computer use says the build has no driver. The Fake agent's `/computer` scenario calls the `computer_*` tools, for trying the checks, cards and label without a model: calls separated by `;` run in turn, and `wait <ms>` holds the turn between them, such as `/computer computer_get_window_state {"pid": 123, "window_id": 4} ; wait 20000`. Turn computer use off in Settings to see the setup card.

| Command                                        | What it does                                         |
| ---------------------------------------------- | ---------------------------------------------------- |
| `pnpm dev`                                     | Run the incremental dev build with local services    |
| `pnpm preview` or `pnpm desktop`               | Run the native release build with local services     |
| `pnpm test`                                    | Run the core tests                                   |
| `pnpm lint` / `pnpm typecheck` / `pnpm format` | Lint, type-check and format the code                 |
| `pnpm build`                                   | Type-check and build the desktop and daemon          |
| `pnpm package`                                 | Build an unpacked app into `dist/` for local testing |
| `pnpm test:gpui`                               | Run native tests and verify the service adapter      |

`pnpm package:gpui` builds an unpacked desktop for the current platform without running the type checks. Its destination in `dist/` must be new.

`pnpm build` also builds the daemon into `out/daemon/`: the `kettu` CLI and the hosts it runs under Node.js. Give it a data folder of its own and run it in the foreground, such as `KETTU_DAEMON_DATA=/tmp/kettu-daemon node out/daemon/main.cjs run`; `status` with the same folder asks the running daemon, `direct` shows the port and the addresses devices connect to directly, which `direct port`, `direct add` and `direct remove` change, `terminal` says whether devices may use the terminal, which `terminal on` and `terminal off` change, and `KETTU_FAKE_AGENT=tools/fake-agent/main.ts` adds the Fake agent. `kettu service install` sets up a real system service, so never run it on a contributor's computer.

Settings › Account and `kettu login` sign in to a Kettu account on `https://www.kettu.sh`, whose pages and `/api/` speak OAuth 2.0 for native apps: the app through the system browser and a loopback redirect, the daemon with a device code. `KETTU_ACCOUNT_URL` points either at another copy of the site and its API, such as `KETTU_ACCOUNT_URL=http://localhost:4321` for one running locally.

A host signed in to a Kettu account notifies its paired iOS devices that ask for it through the push gateway at `https://push.kettu.sh`: each notification is sealed to the device's key and the request signed with the host's, as `src/shared/remote/push.ts` describes. `KETTU_PUSH_URL` points the app or the daemon at another gateway, such as one running locally.

After `pnpm build`, run `node tools/daemon/package.mjs --out dist/daemon` on a supported platform. The package includes the pinned Node.js runtime, the daemon, its Rust host kernel and `bin/kettu`. Use `--node <folder>` to supply an unpacked Node.js release. Linux release builds run `node tools/daemon/build-kernel-linux.mjs` before packaging to target glibc 2.28.

`tools/daemon/install.sh`, which `https://kettu.sh/install` serves, installs a release's package from `https://download.kettu.sh`, or from GitHub's releases when that fails. `KETTU_RELEASES_URL` points it at one other place laid out as GitHub's releases instead, such as a `file://` folder whose `download/v<version>/` holds the package and `kettu-daemon-sha256sums.txt`, for `HOME=<folder> sh tools/daemon/install.sh --version <version> --no-service`; `kettu update` reads the same variable, from a server laid out that way. It and the desktop app's install over SSH check the release key's signatures of `install.sh` and `kettu-daemon-sha256sums.txt`, the `.sig` files a release uploads beside them, and hand the script the verified checksums in `KETTU_CHECKSUMS`, which it then uses in place of downloading them, so such a server needs those files too; run directly, the script trusts the checksums it downloads.

`tools/daemon/Dockerfile` builds the daemon's image from a published release's package, checked against its checksums: `docker build --build-arg VERSION=<version> -f tools/daemon/Dockerfile tools/daemon`, with `--build-arg RELEASES_URL=<place>` for a place other than GitHub's releases. `.github/workflows/docker.yml` does it when a release is published, for amd64 and arm64, runs the daemon in the amd64 image before pushing anything, and pushes to `ghcr.io/kettuai/kettu` as `<version>`, `<major>.<minor>` and, for the newest release, `latest`; run it by hand with a version to publish an earlier release again. The image sets `KETTU_DIRECT_PORT=4567`, which the daemon applies to its direct connections at every start; the daemon picks a random port otherwise.

What is planned next is in the [roadmap](./ROADMAP.md).

## Pull request checks

Every pull request must follow the Git and engineering conventions in [AGENTS.md](./AGENTS.md#conventions), target `dev`, pass CI, pass CLA verification, and receive maintainer review before leaving draft or merging:

```bash
pnpm format:check
pnpm lint
pnpm typecheck
pnpm test
```

## Desktop UI

Use Rust and GPUI for the workbench. The [desktop guide](./docs/gpui-desktop.md) covers input, layout, accessibility and testing. The [asset compiler](./native/desktop/assets.mjs) reads the [built-in palette](./native/desktop/assets/tokens.css), SVG marks and shared translations at build time.

## Dependencies

Put libraries bundled by Vite in `devDependencies`. Reserve `dependencies` for modules loaded at runtime, such as `node-datachannel`. The desktop and daemon include their own Node.js runtime, host services and Rust kernel.
