# SwarmBot

**本地优先的多 Agent 群聊协作工作台与桌面客户端**（Rust 核心引擎 + Electron 桌面端，面向 Apple Silicon macOS / APFS）。

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache--2.0-blue.svg)](LICENSE)
[![Platform: macOS 14+ Apple Silicon](https://img.shields.io/badge/Platform-macOS%2014%2B%20%7C%20arm64%20%7C%20APFS-black.svg)](#prerequisites)
[![Stack: Rust + Electron](https://img.shields.io/badge/Stack-Rust%20%2B%20Electron-orange.svg)](#repository-layout)
[![CI](https://github.com/TinkCarlos/swarmbot/actions/workflows/ci.yml/badge.svg)](https://github.com/TinkCarlos/swarmbot/actions/workflows/ci.yml)

把本机已有的 40+ AI 命令行工具（Antigravity、Claude Code、Codex CLI、OpenCode、Pi、Copilot、Kimi 等）聚合成一个开箱即用的桌面协作团队：**不上传工作区、默认不监听网络端口、通过 APFS 零拷贝真沙箱隔离执行，经宿主独立验收后才原子合回代码。**

![SwarmBot 主界面](docs/assets/home.png)

---

## 核心特色与优势

### 1. 聚合本机 40+ AI CLI，跨 Agent 接力续聊
- 启动时在隔离环境中自动探测本机已安装的命令行 Agent 与认证状态，直接复用已有订阅，无需重复配置 API Key。
- 同一会话支持**中途切换引擎接力续聊**：自动作废旧原生 `--resume` 句柄防上下文错乱，多 Agent 回复气泡独立署名。
- 内置图形化斜杠命令交互（`/login`、`/model`、`/status` 等），告别动辄弹出黑框终端。

### 2. 去中心化多 Agent 群聊与并发分工
- 取消硬编码群主瓶颈：未 `@` 消息广播至全员，各角色按职责自主判断是否参与，无关成员自动 `[PASS]` 不刷屏。
- 支持 `@成员` 点名、单成员 2–5 路方案并行对比、DAG 依赖调度、已验证结果按文件 SHA-256 复用与**强制独立审查（禁止执行者自审）**。

### 3. APFS CoW 零拷贝真沙箱 + 宿主独立验收 + 原子合回
- 基于 macOS APFS `clonefile(2)` / `fclonefileat` 瞬时构造私有 `0700` 隔离工作视图，**禁止 copy fallback 降级或裸写宿主机项目**。
- **执行与验证严格分权**：宿主在隔离克隆内独立拦截空改、越权修改、测试基线篡改与 `0` 用例假绿测试。
- 仅在全部验收通过后经 `SerialMergeQueue` 原子合回；失败或取消时工作区保持原样，零半成品污染。

### 4. 高信号上下文与显著降耗（v5 协作引擎）
- 结合按需上下文投影、**7 维权限隔离共享只读证据缓存**（Singleflight 单飞合并）、动态预算调度与单文件结构化轻量编辑。
- **同口径实测参考**（隔离 Swift 示例工程，统一使用 Pi `deepseek/deepseek-flash` `low`，停用 Codex）：
  - 开启 `executionV5` 后，五轮受控任务中位总消耗 **`7,356` Token**（`[7,234–7,761]`），较同批单人基线 `92,949` 降低 **92.09%（12.64×）**，其中同批单人 15 轮有 1 轮失败（14/15，外部 2/3）、v5 为 **15/15 严格通过**（外部 3/3 全部 41 项 XCTest 0 失败）；未缓存输入+输出降低 **88.52%**（`34,209 → 3,926`），较 v4（`36,624`）降低 **79.91%**，提速 **2.47×**。
  - 共享只读缓存探针：逻辑读 `72` 次 → 物理读 `4` 次，降幅 **94.44%**（64 次缓存命中 + 4 次单飞合并）。
  - *注：以上为单个受控场景实测数据，实际降耗与速度随任务复杂度、代码规模与所选模型而异。*

### 5. 本地优先与纵深安全边界
- **默认离线零端口**：不监听网络端口，全部数据存于 `~/Library/Application Support/SwarmBot`。
- **强隔离通信与进程收割**：单一 Rust 写者守护进程 + 私有 UDS v2（`fd 3` 密钥双向 HMAC 握手、拒接 `v:1` 降级）+ `getpeereid` 同 UID 校验 + 子进程 `env_clear()` 最小白名单环境 + 高置信度凭据自动脱敏 + macOS XNU 僵尸进程组彻底收割。
- **完整的桌面工作台体验**：双栏分屏、应用内 PTY 终端、浅色/深色/跟随系统主题、本地文本与 Office 只读提取、定时任务、完整运行收据与拓扑追溯。

---

## 界面一览

| 主界面（智能体入口与快捷卡片） | 深色模式双栏分屏工作台 |
| :---: | :---: |
| ![SwarmBot 主界面](docs/assets/home.png) | ![深色模式双栏分屏工作台](docs/assets/split-workbench-dark.png) |
| **40+ 本机 Agent 自动探测目录** | **外观与主题设置（浅色 / 深色 / 跟随系统）** |
| ![40+ Agent 目录](docs/assets/agents-catalog.png) | ![外观与主题设置](docs/assets/appearance-themes.png) |

---

## 协作与安全架构

```mermaid
flowchart LR
  UI["Electron 桌面端 (UI / 终端 / 收据)"] --> IPC["私有 UDS v2 (fd 3 密钥 + 双向 HMAC)"]
  IPC --> Daemon["Rust 核心守护进程 (swarmbot)"]
  Daemon --> Sandbox["APFS clonefile 零拷贝沙箱 (0700)"]
  Sandbox --> Exec["多 Agent 并发 / DAG 调度 / 轻量执行"]
  Exec --> Verify["宿主独立验收 (防空改 / 基线篡改 / 假绿)"]
  Verify --> Merge["SerialMergeQueue 原子合回工作区"]
```

---

## Prerequisites

- **OS & Architecture**: Apple Silicon macOS (`arm64` / `aarch64-apple-darwin`), macOS 14 or later on APFS. The Rust core uses macOS-specific APIs (`libproc`, `getpeereid`, and APFS `clonefile(2)` / `fclonefileat`).
- **Rust**: Stable Rust toolchain (`edition = "2021"`, `Cargo.lock` pinned).
- **Node.js & Bun**: Node.js `>=22 <25` (per `desktop/package.json` `engines.node`) and Bun (`desktop/bun.lock`, install with `bun install --frozen-lockfile`).
- **macOS Packaging Tools**: Xcode Command Line Tools (`swift`, `plutil`), required by `desktop/scripts/swarm-afterPack.cjs` and `bun run swarm:install`.

## Repository Layout

- `src/` — Rust core (`swarmbot` daemon/CLI, `swarm-terminal` PTY helper, optional `swarmbot-ui` and `legacy-workbench` features)
- `tests/` — Rust integration and contract tests
- `macos/` — macOS app bundle metadata, icon, and build script
- `docs/` — Usage guide, API, database, regression checklist, and project notes
- `desktop/` — Electron desktop client (adapted from AionUi), `swarm-adapter/`, and unit/integration tests

## Development & Build

### Rust core

```bash
cargo check --locked --bin swarmbot --bin swarm-terminal
cargo build --release --bin swarmbot --bin swarm-terminal
```

### Desktop client

```bash
cd desktop
bun install --frozen-lockfile
bun run dev
```

### Targeted tests

```bash
cargo test --test attachment_contracts
cd desktop
node swarm-adapter/build.mjs && node swarm-adapter/check.mjs
bunx vitest run \
  tests/unit/process/swarmBridge.ipc.test.ts \
  tests/unit/process/swarmBridge.gitSummary.test.ts \
  tests/unit/process/inboxTitles.test.ts \
  tests/unit/renderer/swarm-panes.test.ts \
  tests/unit/renderer/swarm-topology-flow.test.ts \
  tests/unit/renderer/errorDiagnostics.test.ts
```

## Preparing External Resources for Packaging

`desktop/resources/bundled-aioncore/` and `desktop/resources/hub/` are excluded from Git due to binary size limits (including a >100 MB Node.js binary). They are **only required for full macOS app packaging (`bun run swarm:pack`)**, not for Rust checks or desktop unit tests.

### 1. `bundled-aioncore` (`iOfficeAI/AionCore`, pinned to `v0.2.2`)

Run from `desktop/`:

```bash
cd desktop
node scripts/prepareAioncore.js
```

Supported environment overrides (resolved in `desktop/scripts/prepareAioncore.js` and `desktop/packages/shared-scripts/src/prepare-aioncore.js`):

- `AIONUI_BACKEND_LOCAL_BUNDLE_DIR=/path/to/bundle` — copy a complete local bundle containing `aioncore` and `managed-resources/`
- `AIONUI_BACKEND_LOCAL_BINARY=/path/to/aioncore` — local binary fallback
- `AIONUI_BACKEND_VERSION` — override the pinned `aioncoreVersion` (`v0.2.2` in `desktop/package.json`)
- `AIONUI_BACKEND_RUN_ID` — download from an AionCore Manual Build GitHub Actions artifact
- `AIONUI_BACKEND_ARCH` — target architecture (defaults to `process.arch`)
- `GH_TOKEN` / `GITHUB_TOKEN` — optional GitHub API token for download rate limits

Expected output checked by `desktop/scripts/swarm-build.mjs`: `desktop/resources/bundled-aioncore/darwin-arm64/aioncore` (along with `managed-resources/` and `manifest.json`).

### 2. `hub` (`iOfficeAI/AionHub`, default tag `dist-latest`)

Run from `desktop/`:

```bash
cd desktop
node scripts/prepareHubResources.js
```

Optional environment variable: `AIONUI_HUB_TAG=<tag>` (defaults to `dist-latest`).

Expected output checked by `desktop/scripts/swarm-build.mjs`: `desktop/resources/hub/` (containing `index.json`, `manifest.json`, and extension zip archives).

### 3. Production macOS bundle

Once both directories exist, run:

```bash
cd desktop
bun run swarm:pack
```

`desktop/resources/swarm/` runtime artifacts (`swarmbot`, `swarm-terminal`, `worker.mjs`, helper scripts, and `ZeroGrok.LICENSE`) are built and staged automatically by `bun run swarm:pack`.

## Local-First Defaults & Documentation

- Runs locally by default with no required configuration file, account, or API key; app data is stored under `~/Library/Application Support/SwarmBot`.
- Network listening is disabled by default.
- Documentation:
  - [docs/使用说明.md](docs/使用说明.md)
  - [docs/api.md](docs/api.md)
  - [docs/database.md](docs/database.md)
  - [docs/project-notes.md](docs/project-notes.md)

## License & Attribution

Licensed under the [Apache License 2.0](LICENSE).

- Upstream desktop client base: AionUi ([desktop/LICENSE](desktop/LICENSE))
- Adapter and bundled third-party notices: [desktop/swarm-adapter/ZeroGrok.LICENSE](desktop/swarm-adapter/ZeroGrok.LICENSE) and [desktop/resources/swarm/licenses/](desktop/resources/swarm/licenses/)
