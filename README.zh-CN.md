<div align="center">

<img src="client/assets/icon.png" width="96" height="96" alt="Troupe" />

<h1>Troupe</h1>

<p>
  通过一款 macOS 桌面应用，跨多台 Machine 编排 CLI 编程 Agent 团队。<br />
  在一个 Session 中向 Manager 交代任务、实时查看各 Role 终端，并统一审查交付分支。
</p>

<p>
  <a href="https://github.com/CuddlerAI/troupe/releases"><img src="https://img.shields.io/github/v/release/CuddlerAI/troupe?style=flat-square&label=release&labelColor=171717&color=262626" alt="最新发布版本" /></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-262626?style=flat-square&labelColor=171717" alt="Apache License 2.0 许可证" /></a>
  <img src="https://img.shields.io/badge/platform-macOS%20(arm64%20%C2%B7%20x64)-262626?style=flat-square&labelColor=171717" alt="支持平台：macOS arm64 与 x64" />
  <img src="https://img.shields.io/badge/agents-claude%20%C2%B7%20codex%20%C2%B7%20agy-262626?style=flat-square&labelColor=171717" alt="支持的 Agent CLI：claude、codex、agy" />
</p>

<p><a href="README.md">English</a> &middot; <strong>简体中文</strong></p>

<p>
  <a href="#核心特性">核心特性</a> &middot;
  <a href="#工作原理">工作原理</a> &middot;
  <a href="#快速开始">快速开始</a> &middot;
  <a href="#从源码构建-troupeapp">从源码构建</a> &middot;
  <a href="#控制面配置">控制面配置</a> &middot;
  <a href="#文档索引">文档索引</a>
</p>

</div>

<p align="center">
  <img src="docs/assets/session-workspace.png" alt="Troupe Session 界面：左侧展示 Project 与任务进度，中间为 Manager 对话与交付状态条，右侧展示远端 Machine 上正在运行的 RD Role 实时终端" width="100%" />
</p>

## 核心特性

- **Manager 统筹的 Bot 团队：** 在 Session 中与 Project 的 Manager 讨论需求；Manager 会拆解任务、发起 Worktree、调度各专业 Role（`RD`、`Reviewer`、`QA`、`Expert`）协同推进并汇总交付结果。
- **原生 CLI 驱动，无需 API Key：** 通过按优先级排列的 CLI Profile，直接复用各执行 Machine 上已登录账号的 `claude`、`codex` 与 `agy` 命令行工具。
- **跨 Machine 执行与 Handoff：** 将 Manager 与 Role Pane 按需部署在本地或远端 Machine 上，并在切换 CLI 提供商或 Machine 时，经由 Handoff 完整移交当前分支、未提交改动与上下文。
- **实时终端、Task Board 与 Explorer：** 并排查看 `herdr-core` 实时终端，在可视化 Task Board 上追踪调度拓扑与逐步回放，并在内置 Explorer 中直接预览对话引用的代码与报告。
- **Project Home 与可复用配置：** 在 Project Home 上通过内置与自定义 Widget 监控代码库健康度，并借助可复用的 Team、Role、Skill Pack、Machine Profile 以及由 Auth Broker 集中授权的 Plugin 统一团队环境。

| Task Board 与实时调度 | Project Home 与质量看板 |
| :---: | :---: |
| ![Troupe Task Board 界面：展示实时 Role 调度信号拓扑、工作项与执行动态](docs/assets/task-board.png) | ![Troupe Project Home 界面：展示主 Machine 状态、集成分支、默认 Team 与质量 Widget 看板](docs/assets/project-home.png) |
| 实时呈现 Role 调度拓扑、工作项状态与步骤回放。 | 一览主 Machine 状态、集成分支与可编排质量 Widget。 |

## 工作原理

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/architecture-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/architecture-light.svg" />
    <img src="docs/assets/architecture-dark.svg" alt="Troupe 架构图：Troupe.app 通过 SSH stdio/OpenRPC 与实时终端流连接运行 trp 与 herdr-core 的控制面 Machine，再由控制面向主 Machine 与执行 Machine 调度 Manager 和 Role Pane" width="100%" />
  </picture>
</p>

1. 每个 **Project** 指向一个 Git 仓库及其集成分支（或普通本地目录），并指定一台主 **Machine**。
2. 每个 **Manager** 负责 Project 内的一块范围。新建一个 **Session** 即可与该 Manager 规划和讨论任务。
3. Manager 发起 **Worktree** 来追踪任务文件、各角色的工作目录（如 `git worktree` 或审查目录）以及交付分支。每个 Role 拥有一个 **Pane**，连接至目标 Machine 上由 [herdr-core](protocol/hc-doc.md) 托管的 **Terminal**（默认运行在 Project 的主 Machine 上，也可按 CLI Profile 绑定至其他 Machine）。
4. 随时跟进对话、查看 Role 实时终端或 Task Board，并在审查完交付物后对 Session 执行**归档**。

在 **Settings → Interface → Appearance** 选择 **Light**、**Dark** 或 **Auto**，也可按 `⌘K` / `Ctrl+K` 搜索 **Theme** 快速切换。默认的 Auto 跟随系统外观。浅色下 Terminal 和 PCB 默认保持深色，选择 **Match theme** 可让两者随窗口变浅。两项偏好只在本机保存。

macOS 桌面应用可直连本机**控制面**，也可通过 SSH stdio 连接远端控制面。控制面 `trp` 在 SQLite 中保存 Project、Session 与 Worktree 的权威状态。Machine 休眠时，其上的工作会暂停。实时终端画面默认经控制面 Machine 上的 `herdr-core` 转发；当本机 Mac 上的 `hc` 已具备到目标 Machine 的连通路由时，客户端会自动切换为本地直连。

## 运行要求

| 组件 | 平台与工具要求 |
| --- | --- |
| 桌面端 | macOS，支持 Apple Silicon（`arm64`）与 Intel（`x64`） |
| 控制面 | Linux 或 macOS（`x86_64` 或 `arm64`），具备 Git 访问能力，远程连接另需 SSH |
| 终端运行时 | 版本与 [HC_VERSION](HC_VERSION) 一致的 herdr-core（`hc`） |
| 编程 Agent | 各执行 Machine 上在运行账号下至少安装并登录一个受支持的 CLI（`claude`、`codex` 或 `agy`） |

> [!TIP]
> 请从同一个 [GitHub Release](https://github.com/CuddlerAI/troupe/releases) 下载版本匹配的桌面端与控制面产物。安装前请一并下载 `SHA256SUMS`，使用 `shasum -a 256` 或 `sha256sum` 计算校验和并与清单逐一核对。

## 快速开始

### 安装桌面端

**通过终端一键安装（推荐）**

如果 Troupe 正在运行，请先退出，然后运行 [scripts/install-mac.sh](scripts/install-mac.sh)：

```sh
curl -fsSL https://raw.githubusercontent.com/CuddlerAI/troupe/main/scripts/install-mac.sh | sh
```

脚本会自动选择适用于 Apple Silicon 或 Intel 的最新版磁盘镜像，对照 `SHA256SUMS` 校验后安装到 `/Applications/Troupe.app`，且不带浏览器的 `com.apple.quarantine` 隔离标记。

**通过浏览器下载**

前往 [GitHub Releases](https://github.com/CuddlerAI/troupe/releases) 下载对应架构的安装包：Apple Silicon 选择 `Troupe-<version>-darwin-arm64.dmg`，Intel 选择 `Troupe-<version>-darwin-x64.dmg`。打开磁盘镜像，将 **Troupe.app** 拖入 **Applications** 后启动。

> [!NOTE]
> 早期公开发布的 macOS 版本使用临时签名（ad-hoc），未经 Apple 公证。
>
> 1. 如果 macOS 提示“Troupe”已损坏，无法打开，或提示无法验证开发者，请点按**取消**，不要将 Troupe 移到废纸篓。
> 2. 对照同一版本的 `SHA256SUMS` 核对所下载 `.dmg` 文件的 SHA-256 校验和。仅在校验和一致且下载来源可信时继续。
> 3. 在终端运行 `xattr -dr com.apple.quarantine /Applications/Troupe.app`，清除浏览器为 Troupe 添加的隔离标记，然后重新打开 Troupe。
> 4. 如果 Gatekeeper 仍然拦截首次启动，请前往**系统设置 > 隐私与安全性 > 仍要打开**，按提示确认。
>
> 请保持 Gatekeeper 开启。详见 [Apple 官方应用打开指南](https://support.apple.com/en-us/102445)。

### 连接控制面

在 **Manage connections → Saved** 选择 **This machine → Set up & connect**。确认后，Troupe 会安装内置 `trp`、注册后台服务、启动 `herdr-core` 并直连本机。缺少兼容版本时，选择 **Install herdr-core & retry**。本机直连无需 SSH，也不提供配对码。其他电脑可通过 Tailscale 或 SSH 连接。

macOS 上，`trp control install` 在当前图形登录会话中注册 LaunchAgent，默认文件为 `~/Library/LaunchAgents/ai.troupe.control.plist`。隔离安装可设置 `TROUPE_LAUNCHD_LABEL` 和 `TROUPE_LAUNCH_AGENTS_DIR`（绝对路径）。Linux 使用 systemd 用户服务。用 `trp control status --json` 查看状态，`trp control restart` 重启，`trp control uninstall` 卸载服务并保留 Project 和 Session 数据。直连后也可在 **Settings → Control Plane** 操作。

连接远端控制面时，按以下步骤操作。

1. **安装 `herdr-core`：** 在每台需要运行终端的 Machine 上使用[上游安装脚本](https://releases.herdr.dev/core/install.sh)安装。建议在对应版本的源码目录中先审阅安装脚本，再按 [HC_VERSION](HC_VERSION) 锁定版本安装：

```sh
curl -fsSL https://releases.herdr.dev/core/install.sh -o hc-install.sh
less hc-install.sh
HC_VERSION="$(cat HC_VERSION)" sh hc-install.sh
export PATH="$HOME/.local/bin:$PATH"
hc --version
```

2. **安装并启动 `trp`：** 在控制面 Machine 上安装匹配的 `trp` 二进制。例如，在具备 systemd 用户会话的 Linux `x86_64` Machine 上，校验下载文件后在下载目录执行：

```sh
mkdir -p "$HOME/.local/bin"
install -m 755 trp-x86_64-unknown-linux-musl "$HOME/.local/bin/trp"
trp --version
trp control install
```

Linux `arm64` 请使用 `trp-aarch64-unknown-linux-musl`；macOS 对应二进制为 `trp-aarch64-apple-darwin` 与 `trp-x86_64-apple-darwin`。

`trp control install` 会自动启动 Troupe 专用的本机 `herdr-core` 会话（默认 `HC_SESSION=troupe`）。如需指定其他会话，请在安装时设置 `TROUPE_HC_SESSION`。安装程序会忽略当前终端的 `HC_SESSION` 和 `HC_SOCKET`。

`trp control` 在启动时或本机 socket 无法连接时会按需启动该会话，Machine 重启后也能自动恢复。若在运行时为当前会话显式指定了 `HC_SOCKET`，则由该 socket 的管理方负责启动。

若控制面 Machine 在 **Machines & Models** 中持续离线，可在该 Machine 上检查会话状态，必要时手动启动。如果之后才安装 `herdr-core`，点击 **Retry** 即可重新检查。

```sh
HC_SESSION=troupe hc server status
HC_SESSION=troupe hc server start
```

3. **验证 SSH 并在 Troupe 中连接：** 确保非交互式 SSH 登录的 `PATH` 能找到 `trp` 与 `hc`。假设 SSH 别名为 `devbox`，在 Mac 上执行验证：

```sh
ssh -o BatchMode=yes devbox 'trp --version && hc --version'
```

打开 Troupe，在连接设置中选择该 SSH 别名，前往 **Machines & Models** 检查可用 CLI，随后登记 Project 即可与 Manager 开启第一个 Session。

> [!IMPORTANT]
> 编程 Agent 会继承其所在本机账号的系统权限。授权其访问代码仓库或 Machine 之前，请先阅读 [SECURITY.md](SECURITY.md)。

## 从源码构建 Troupe.app

在运行 Troupe 的 Mac 上预先安装 Xcode Command Line Tools、Git、[rustup](https://rustup.rs/) 以及 Node.js 与 npm。仓库通过 [rust-toolchain.toml](rust-toolchain.toml) 锁定 Rust 版本，通过 [.nvmrc](.nvmrc) 锁定 Node.js 版本。安装 `nvm` 后，在仓库根目录依次执行：

```sh
nvm install
nvm use
rustup show active-toolchain
rustup target add "$(rustc -vV | awk '/^host:/ {print $2}')"
make install
npm run package:mac -w @troupe/client
open "client/release/Troupe-darwin-$(node -p 'process.arch')/Troupe.app"
```

请确保使用与本机 Mac 架构匹配的原生 Node.js。打包命令会编译匹配版本的 `trp` 并内置到 `Troupe.app` 中，同时在 `client/release/` 下生成 DMG 安装包与 `SHA256SUMS`。

## 控制面配置

在控制面进程环境中设置以下变量可覆盖默认轮询周期与超时阈值，单位均为秒。

| 环境变量 | 默认值 | 说明 |
| --- | ---: | --- |
| `TROUPE_SKILL_PACK_CHECK_SECS` | 600 | 检查 Skill Pack 来源是否有更新的周期。 |
| `TROUPE_GIT_TIMEOUT_SECS` | 180 | 单次 Skill Pack Git 命令的超时上限。 |
| `TROUPE_DELIVERY_CHECK_SECS` | 60 | 刷新代码托管授权状态与交付 PR 的周期。 |
| `TROUPE_ARCHIVE_WAIT_SECS` | 120 | 归档时等待 Manager 完成当前轮回复的时长。 |
| `TROUPE_HANDOFF_READY_SECS` | 30 | Handoff 期间等待新 CLI 上报就绪信号的时长。 |
| `TROUPE_STALLED_SECS` | 120 | 工作中 Pane 的终端画面持续无变化后标记为状态未知的阈值。 |

<details>
<summary>测试配置与浏览器版面检查</summary>

启用 `trp/test-support` 编译的版本支持为以下测试变量设置 1 或 2 秒：`TROUPE_TEST_CONTROL_TIMEOUT_SECS`（控制命令超时）、`TROUPE_TEST_COLLECTOR_TIMEOUT_SECS`（指标采集超时）、`TROUPE_TEST_STARTUP_WATCH_SECS`（启动观察窗口）、`TROUPE_TEST_PROMPT_READY_SECS`（提示词就绪等待）以及 `TROUPE_TEST_CONTINUE_SECS`（额度恢复后继续执行等待）。

执行 `make install` 后，运行 `npx playwright-core install chromium-headless-shell`。浏览器版面检查使用模拟控制面运行，并将截图保存至 `client/dist/layout/`。

| 命令 | 浏览器检查场景 |
| --- | --- |
| `make layout-check` | [对话流](client/tests/layout/flow-layout.ts)、[控制面切换](client/tests/layout/control-layout.ts)、[Pane 操作](client/tests/layout/pane-layout.ts)、[Project Home 与设置](client/tests/layout/project-home-layout.ts)、[附件预览](client/tests/layout/attachment-layout.ts)、[看板导航](client/tests/layout/board-nav-layout.ts)、[角色管理与新建 Project](client/tests/layout/roles-layout.ts)、[多 Project 侧栏](client/tests/layout/sidebar-rail-layout.ts)、[快捷键效率](client/tests/layout/efficiency-layout.ts)、[表单校验](client/tests/layout/form-validation-layout.ts)、[分栏浏览器](client/tests/layout/right-split-browser-layout.ts)、[任务看板回放](client/tests/layout/board-pcb-layout.ts)、[Project 终端](client/tests/layout/project-terminal-layout.ts)、[Explorer 文件浏览](client/tests/layout/right-sidebar-explorer-layout.ts)、[离线状态](client/tests/layout/offline-layout.ts)、[Skills 同步](client/tests/layout/skill-layout.ts)、[Plugins 配置](client/tests/layout/plugin-layout.ts)、[设置界面](client/tests/layout/settings-layout.ts)、[浅色与深色主题](client/tests/layout/appearance-layout.ts)、[视觉基线](client/tests/layout/ui-baseline-layout.ts) |

构建完成后，可在仓库根目录使用 `node` 单独复现任意场景：

```text
client/dist/tests/layout/flow-layout.js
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
client/dist/tests/layout/ui-baseline-layout.js
```

</details>

## 文档索引

| 文档 | 内容范围 |
| --- | --- |
| [GLOSSARY.md](GLOSSARY.md) | 领域模型与官方术语约定 |
| [protocol/client.md](protocol/client.md) | 客户端 API、生命周期、重连与事件语义 |
| [protocol/openrpc.json](protocol/openrpc.json) | 控制面方法与事件的 OpenRPC 生成契约 |
| [protocol/stdio.md](protocol/stdio.md) | SSH stdio 帧格式、流量控制与调度机制 |
| [protocol/hc-doc.md](protocol/hc-doc.md) | `herdr-core` 文档通道、对话记录读取与交付命令 |
| [SECURITY.md](SECURITY.md) | 安全模型、账号权限边界与漏洞上报流程 |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 问题反馈规范与本地构建测试检查 |

## 反馈与许可证

本项目在私有仓库中进行日常开发，每次发布时向本公开仓库单向同步源码快照。欢迎通过 [GitHub Issues](https://github.com/CuddlerAI/troupe/issues/new/choose) 提交缺陷报告或功能建议；当前暂不接受合并外部 Pull Request。本地校验与参与方式详见 [CONTRIBUTING.md](CONTRIBUTING.md)。

Troupe 基于 [Apache License 2.0](LICENSE) 开源发布。
