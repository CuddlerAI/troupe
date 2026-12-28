<div align="center">

<img src="client/assets/icon.png" width="96" height="96" alt="Troupe" />

<h1>Troupe</h1>

<p>
  Orchestrate teams of CLI coding agents across Machines from one macOS desktop app.<br />
  Brief a Manager, watch each Role in a live terminal, and review delivery branches in one Session.
</p>

<p>
  <a href="https://github.com/CuddlerAI/troupe/releases"><img src="https://img.shields.io/github/v/release/CuddlerAI/troupe?style=flat-square&label=release&labelColor=171717&color=262626" alt="Latest release" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-262626?style=flat-square&labelColor=171717" alt="Apache License 2.0" /></a>
  <img src="https://img.shields.io/badge/platform-macOS%20(arm64%20%C2%B7%20x64)-262626?style=flat-square&labelColor=171717" alt="Platform: macOS arm64 and x64" />
  <img src="https://img.shields.io/badge/agents-claude%20%C2%B7%20codex%20%C2%B7%20agy-262626?style=flat-square&labelColor=171717" alt="Supported agents: claude, codex, agy" />
</p>

<p><strong>English</strong> &middot; <a href="README.zh-CN.md">简体中文</a></p>

<p>
  <a href="#features">Features</a> &middot;
  <a href="#how-it-works">How it works</a> &middot;
  <a href="#quick-start">Quick start</a> &middot;
  <a href="#build-troupeapp-from-source">Build from source</a> &middot;
  <a href="#control-plane-timing">Configuration</a> &middot;
  <a href="#documentation">Documentation</a>
</p>

</div>

<p align="center">
  <img src="docs/assets/session-workspace.png" alt="Troupe Session view showing a Manager conversation, delivery status strip, and a live RD Role terminal running on a remote Machine" width="100%" />
</p>

## Features

- **Manager-led Bot Teams:** Discuss work with a Project's Manager in a Session; the Manager breaks down tasks, starts a Worktree, dispatches specialized Roles (`RD`, `Reviewer`, `QA`, `Expert`), and summarizes deliverables.
- **Native CLI Agents, No API Keys:** Launch `claude`, `codex`, and `agy` directly under the CLI accounts already signed in on each execution Machine using ordered CLI Profiles.
- **Multi-Machine Execution and Handoff:** Place Manager and Role Panes across local or remote Machines, and transfer active branches, uncommitted changes, and context between CLI providers or Machines through Handoff.
- **Live Terminals, Task Board, and Explorer:** Follow live `herdr-core` terminals side by side, inspect dispatch topology and step-by-step replay on the visual Task Board, and preview referenced code or reports inline in the built-in Explorer.
- **Project Home and Reusable Configuration:** Track repository health with built-in and custom Widgets on Project Home, and standardize environments with reusable Teams, Roles, Skill Packs, Machine Profiles, and Plugins backed by the Auth Broker.

| Task Board & live dispatch | Project Home & quality dashboard |
| :---: | :---: |
| ![Troupe Task Board displaying live dispatch topology, work items, and execution activity](docs/assets/task-board.png) | ![Troupe Project Home showing repository metadata, default Team, and quality Widgets](docs/assets/project-home.png) |
| Real-time Role signal topology, work items, and step replay. | Primary Machine status, integration branch, and configurable Widgets. |

## How it works

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/architecture-light.svg" />
    <img src="docs/assets/architecture-dark.svg" alt="Troupe architecture diagram showing Troupe.app connecting to the Control plane Machine (trp and herdr-core) over SSH stdio/OpenRPC and live terminal streams, which schedules Manager and Role Panes across Primary and Execution Machines" width="100%" />
  </picture>
</p>

1. A **Project** points to a Git repository and its integration branch, or to a plain directory, with a designated primary **Machine**.
2. A **Manager** owns a scope of work in the Project. Start a **Session** to plan and discuss a task with that Manager.
3. The Manager starts a **Worktree** to track the task file, working directories (such as a `git worktree` or review directory), and delivery branches. Each Role gets a **Pane** attached to a **Terminal** managed by [herdr-core](protocol/hc-doc.md) on the target Machine (defaulting to the Project's primary Machine, or another Machine bound by its CLI Profile).
4. Follow the conversation, inspect live Role terminals or the Task Board, and review deliverables before **Archiving** the Session.

Choose **Light**, **Dark** or **Auto** in **Settings → Interface → Appearance** or by searching for **Theme** with `⌘K` / `Ctrl+K`. Auto follows the OS by default. Terminals and the PCB circuit stay dark in Light mode until you choose **Match theme**. Both preferences are saved on this desktop.

The macOS desktop app connects directly to a local **control plane** or to a remote one over SSH stdio. The control plane (`trp`) stores authoritative Project, Session, and Worktree state in SQLite. Work on a sleeping Machine pauses. Live terminal streams route through `herdr-core` on the control plane Machine by default, and switch to a direct local `hc` connection automatically when your Mac already has a connected route to the target Machine.

## Requirements

| Component | Platforms and tools |
| --- | --- |
| Desktop | macOS on Apple Silicon (`arm64`) or Intel (`x64`) |
| Control plane | Linux or macOS on x86_64 or arm64, with Git and, for remote connections, SSH access |
| Terminals | herdr-core (`hc`) at the version pinned in [HC_VERSION](HC_VERSION) |
| Coding agents | At least one supported CLI (`claude`, `codex`, or `agy`) installed and signed in under the account that runs it on each execution Machine |

> [!TIP]
> Use matching desktop and control plane builds from the same [GitHub release](https://github.com/CuddlerAI/troupe/releases). Download `SHA256SUMS` alongside the release assets, compute each digest with `shasum -a 256` or `sha256sum`, and verify it against the checksum file before installing.

## Quick start

### Install the desktop

**Install from Terminal (recommended)**

Quit Troupe if it is running, then run [scripts/install-mac.sh](scripts/install-mac.sh):

```sh
curl -fsSL https://raw.githubusercontent.com/CuddlerAI/troupe/main/scripts/install-mac.sh | sh
```

The script selects the latest disk image for Apple Silicon or Intel, verifies its checksum against `SHA256SUMS`, and installs `/Applications/Troupe.app` without the browser's `com.apple.quarantine` flag.

**Download in a browser**

Download `Troupe-<version>-darwin-arm64.dmg` for Apple Silicon or `Troupe-<version>-darwin-x64.dmg` for Intel from [GitHub Releases](https://github.com/CuddlerAI/troupe/releases). Open the disk image, drag **Troupe.app** into **Applications**, and launch it.

> [!NOTE]
> Early public macOS builds use ad-hoc signatures and have not been notarized by Apple.
>
> 1. If macOS says `"Troupe" is damaged and can't be opened` or that the developer cannot be verified, click **Cancel**. Do not move Troupe to the Trash.
> 2. Compare the SHA-256 checksum of the downloaded `.dmg` with its entry in `SHA256SUMS` from the same release. Continue only if they match and you trust the source.
> 3. In Terminal, run `xattr -dr com.apple.quarantine /Applications/Troupe.app` to remove the browser's quarantine flag from Troupe. Then open Troupe again.
> 4. If Gatekeeper still blocks the first launch, choose **System Settings > Privacy & Security > Open Anyway** and confirm.
>
> Keep Gatekeeper enabled. See [Apple's guidance on opening apps](https://support.apple.com/en-us/102445).

### Connect a control plane

In **Manage connections → Saved**, choose **This machine → Set up & connect**. Confirm to install the bundled `trp`, register the background service, start `herdr-core` and connect locally. If prompted, choose **Install herdr-core & retry**. Local connections use no SSH and have no pairing code. To connect from another computer, use Tailscale or SSH.

On macOS, `trp control install` registers a LaunchAgent at `~/Library/LaunchAgents/ai.troupe.control.plist` in your GUI login session. For isolated installations, set `TROUPE_LAUNCHD_LABEL` and `TROUPE_LAUNCH_AGENTS_DIR` (absolute path). Linux uses a systemd user service. Inspect the service with `trp control status --json`. Use `trp control restart` to restart it or `trp control uninstall` to remove it and retain Project and Session data. These actions are also in **Settings → Control Plane** when connected locally.

For a remote control plane, follow these steps.

1. **Install `herdr-core`** on each Machine that runs terminals using the [upstream installer](https://releases.herdr.dev/core/install.sh). From the matching source checkout, review the installer and pin the version from [HC_VERSION](HC_VERSION):

```sh
curl -fsSL https://releases.herdr.dev/core/install.sh -o hc-install.sh
less hc-install.sh
HC_VERSION="$(cat HC_VERSION)" sh hc-install.sh
export PATH="$HOME/.local/bin:$PATH"
hc --version
```

2. **Install and start `trp`** on the control plane Machine. For example, on a Linux `x86_64` Machine with a systemd user session, download the matching `trp` binary, verify its digest, and run the following commands in the download directory:

```sh
mkdir -p "$HOME/.local/bin"
install -m 755 trp-x86_64-unknown-linux-musl "$HOME/.local/bin/trp"
trp --version
trp control install
```

On Linux `arm64`, use `trp-aarch64-unknown-linux-musl`. The macOS binaries are `trp-aarch64-apple-darwin` and `trp-x86_64-apple-darwin`.

`trp control install` starts Troupe's dedicated local `herdr-core` session (default `HC_SESSION=troupe`). To choose another session, set `TROUPE_HC_SESSION` when installing. The installer ignores the terminal's `HC_SESSION` and `HC_SOCKET`.

`trp control` starts the session as needed on startup, after a reboot, or when the local socket stops accepting connections. If you explicitly set `HC_SOCKET` for the selected session at runtime, the socket owner manages startup.

If the control plane Machine stays offline in **Machines & Models**, check the session on that Machine and start it if needed. If you installed `herdr-core` later, click **Retry** to check again.

```sh
HC_SESSION=troupe hc server status
HC_SESSION=troupe hc server start
```

3. **Verify SSH and connect in Troupe.** Make sure a non-interactive SSH login can resolve both `trp` and `hc`. For an SSH alias named `devbox`, check from your Mac:

```sh
ssh -o BatchMode=yes devbox 'trp --version && hc --version'
```

In Troupe, select the SSH alias in the connection settings, check available CLIs under **Machines & Models**, register a Project, and start a Session with its Manager.

> [!IMPORTANT]
> Coding agents inherit the permissions of the local accounts under which they run. Review [SECURITY.md](SECURITY.md) before granting them access to a repository or Machine.

## Build Troupe.app from source

On the Mac that will run Troupe, install the Xcode Command Line Tools, Git, [rustup](https://rustup.rs/), and Node.js with npm. The repository pins Rust in [rust-toolchain.toml](rust-toolchain.toml) and Node.js in [.nvmrc](.nvmrc). With `nvm` installed, run the following from the repository root:

```sh
nvm install
nvm use
rustup show active-toolchain
rustup target add "$(rustc -vV | awk '/^host:/ {print $2}')"
make install
npm run package:mac -w @troupe/client
open "client/release/Troupe-darwin-$(node -p 'process.arch')/Troupe.app"
```

Use a native Node.js build for your Mac architecture. The packaging command compiles the matching `trp` binary, bundles it inside `Troupe.app`, and writes a DMG and `SHA256SUMS` under `client/release/`.

## Control plane timing

Set these environment variables in the control plane process to override the default polling and timeout intervals. All values are in seconds.

| Variable | Default | Purpose |
| --- | ---: | --- |
| `TROUPE_SKILL_PACK_CHECK_SECS` | 600 | Check Skill Pack sources for updates. |
| `TROUPE_GIT_TIMEOUT_SECS` | 180 | Limit each Skill Pack Git command. |
| `TROUPE_DELIVERY_CHECK_SECS` | 60 | Refresh code hosting access and delivery pull requests. |
| `TROUPE_ARCHIVE_WAIT_SECS` | 120 | Wait for the Manager to finish the current turn during archive. |
| `TROUPE_HANDOFF_READY_SECS` | 30 | Wait for the new CLI to signal readiness during a Handoff. |
| `TROUPE_STALLED_SECS` | 120 | Mark a working Pane's status as unknown if the terminal stops changing. |

<details>
<summary>Test settings and browser checks</summary>

Builds with `trp/test-support` accept 1 or 2 seconds for `TROUPE_TEST_CONTROL_TIMEOUT_SECS` (control commands), `TROUPE_TEST_COLLECTOR_TIMEOUT_SECS` (collection), `TROUPE_TEST_STARTUP_WATCH_SECS` (startup observation), `TROUPE_TEST_PROMPT_READY_SECS` (prompt readiness), and `TROUPE_TEST_CONTINUE_SECS` (resuming after quota recovery).

After `make install`, run `npx playwright-core install chromium-headless-shell`. The browser checks use a simulated control plane and save screenshots under `client/dist/layout/`.

| Command | Browser scenarios |
| --- | --- |
| `make layout-check` | [conversation flow](client/tests/layout/flow-layout.ts), [history loading](client/tests/layout/history-loading-layout.ts), [control plane switching](client/tests/layout/control-layout.ts), [Pane actions](client/tests/layout/pane-layout.ts), [Project settings](client/tests/layout/project-home-layout.ts), [attachments](client/tests/layout/attachment-layout.ts), [board navigation](client/tests/layout/board-nav-layout.ts), [Roles and Project creation](client/tests/layout/roles-layout.ts), [large Project lists](client/tests/layout/sidebar-rail-layout.ts), [shortcuts](client/tests/layout/efficiency-layout.ts), [form validation](client/tests/layout/form-validation-layout.ts), [split browser](client/tests/layout/right-split-browser-layout.ts), [board replay](client/tests/layout/board-pcb-layout.ts), [Project terminals](client/tests/layout/project-terminal-layout.ts), [Explorer](client/tests/layout/right-sidebar-explorer-layout.ts), [offline state](client/tests/layout/offline-layout.ts), [Skills](client/tests/layout/skill-layout.ts), [Plugins](client/tests/layout/plugin-layout.ts), [Settings shell](client/tests/layout/settings-layout.ts), [Light and Dark appearance](client/tests/layout/appearance-layout.ts), [Find in view](client/tests/layout/find-in-page-layout.ts), [visual baseline](client/tests/layout/ui-baseline-layout.ts) |

To reproduce a single scenario after the build, run `node` from the repository root with one of these entry points.

```text
client/dist/tests/layout/flow-layout.js
client/dist/tests/layout/history-loading-layout.js
client/dist/tests/layout/control-layout.js
client/dist/tests/layout/pane-layout.js
client/dist/tests/layout/project-home-layout.js
client/dist/tests/layout/attachment-layout.js
client/dist/tests/layout/board-nav-layout.js
client/dist/tests/layout/roles-layout.js
client/dist/tests/layout/sidebar-rail-layout.js
client/dist/tests/layout/efficiency-layout.js
client/dist/tests/layout/form-validation-layout.js
client/dist/tests/layout/right-split-browser-layout.js
client/dist/tests/layout/board-pcb-layout.js
client/dist/tests/layout/project-terminal-layout.js
client/dist/tests/layout/right-sidebar-explorer-layout.js
client/dist/tests/layout/offline-layout.js
client/dist/tests/layout/skill-layout.js
client/dist/tests/layout/plugin-layout.js
client/dist/tests/layout/settings-layout.js
client/dist/tests/layout/appearance-layout.js
client/dist/tests/layout/find-in-page-layout.js
client/dist/tests/layout/ui-baseline-layout.js
```

</details>

## Documentation

| Document | Scope |
| --- | --- |
| [GLOSSARY.md](GLOSSARY.md) | Domain model and official terminology |
| [protocol/client.md](protocol/client.md) | Client API, lifecycle, reconnection, and event semantics |
| [protocol/openrpc.json](protocol/openrpc.json) | Generated OpenRPC schema for control plane methods and events |
| [protocol/stdio.md](protocol/stdio.md) | SSH stdio frame layout, flow control, and scheduling |
| [protocol/hc-doc.md](protocol/hc-doc.md) | `herdr-core` document channels, transcript reads, and delivery commands |
| [SECURITY.md](SECURITY.md) | Security model, account permissions, and vulnerability reporting |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Issue reporting guidelines and local build/test checks |

## Feedback and license

Development takes place in a private repository. We publish one-way source snapshots here for each release. We welcome [bug reports and feature requests](https://github.com/CuddlerAI/troupe/issues/new/choose). We do not currently merge external pull requests. See [CONTRIBUTING.md](CONTRIBUTING.md) for local checks and ways to help.

Troupe is available under the [Apache License 2.0](LICENSE).
