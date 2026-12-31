# SwarmBot 现有功能与回归验收清单

## 版本迭代记录

| 文档版本/任务标识 | 北京时间 | 新增/修改/废止摘要 | 影响的功能/章节 | 原因及需求/决定来源 | 适用代码版本/快照与环境 | 验证证据或未验缺口 |
|---|---|---|---|---|---|---|
| v0.1-design | 2026-12-11 11:17 +08:00 | 首次建立独立应用功能与回归清单基线：登记拟新增 `SWARM-01`～`SWARM-06` 功能域、继承 `ZeroGrok` 既有回归基线，以及 `CASE-01`～`CASE-16` 待实施验证用例 | 全文（1～3 节） | 需求 [20261211-1029-swarmbot-详细需求文档.md](../.talking-us/20261211-1029-swarmbot-详细需求文档.md) (`v1.0`) 与设计 [20261211-1117-swarmbot-开发设计文档.md](../.talking-us/20261211-1117-swarmbot-开发设计文档.md) (`v1.0-draft`) | `ZeroGrok` v0.1.6；`AionUi` `e108b6b5`；`AionCore` `503a8719`；macOS APFS | 全部 `SWARM-*` 功能与 `CASE-*` 用例均为**待实施 / 待执行**状态 |
| v0.3-design | 2026-12-11 11:48 +08:00 | 对齐新状态/权限/SQL，保留 CASE-01～16，新增断线、对账与隔离 CASE-17～23 及 V-01～04 门禁 | SWARM-01～06、§2–§4 | [需求 v1.0](../.talking-us/20261211-1029-swarmbot-详细需求文档.md)、[设计 v1.1](../.talking-us/20261211-1148-swarmbot-开发设计文档.md)、审核 P1/P2 | 固定上游源码；本机 SQLite 3.53.3 空库；目标 macOS arm64/APFS | CASE-15 的 DDL/计划子项通过；其余待实施或待许可 |
| v0.4-design | 2026-12-11 12:26 +08:00 | PEND-02 单 Bot 比较回归；追加 V-01 锁定原生 SQLite、arm64 打包和冷启动结果 | SWARM-04、CASE-01/10/15/21、V-01 | 用户确认 PEND-02、设计 v1.1 | AionUi e108b6b5；Electron 37.10.3 arm64 | 定向重建后包内 SQLite 与打包通过；受保护环境完整 Electron 冷启动未通过 |
| v0.5-design | 2026-12-11 14:31 +08:00 | 增加首个 Iced 执行链 CASE-24～34、V-05，保留旧证据 | SWARM-03/04/05/06；§5 | [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md) | 本机 M5/macOS 27.0.1，Rust 原生目标 | 新产品路径均待实施/待执行 |
| v0.6-v05-impl | 2026-12-11 16:08 +08:00 | 登记 SwarmBot 最小 Rust UDS 入口实装与 V-05 六场景沙箱实测结果，重新分层判定 V-05 门禁 | §5；V-05、CASE-28/30/32/34 子项 | 用户授权在 SwarmBot 落地最小实现并重判 V-05 | 本地未提交 `swarmbot v0.1.0`（Rust 1.97.1、SQLite 3.49.1、macOS 27.0.1 arm64/APFS） | **SwarmBot Rust UDS 离线机制子门禁 PASS（6/6 + 竞态/僵尸/安全反例）**；**V-05 产品放行仍未闭合（继续关闭真实 CLI）** |
| v0.7-iced-ui-slice | 2026-12-12 18:18 +08:00 | 新增 UI-01～04，区分最小离线窗口和完整产品 | §5 / CASE-24、28、31 | 用户要求最小 Iced 群聊接入离线 UDS | 本机未提交，macOS 27.0.1 arm64、Rust 1.97.1、Iced 0.14.0 | 12 项定向检查通过；真实输入法、双轮、重启快照通过 |
| v0.7.1-group-submit-watch | 2026-12-12 18:33 +08:00 | 新增 UI-05、06；区分真窗与状态测试 | §5 | 继续修复跨群发送与长会话进度追踪 | 本机未提交，macOS arm64、Iced 0.14.0 | 定向检查 6+7+1 通过，双群各一轮，无重派 |
| v0.8.0-desktop-offline | 2026-12-12 20:04 +08:00 | 记录现行离线交付及受限项 | 6. 节 | 完整需求 1238、Iced 1431 | Apple Silicon / APFS | 见 desktop-product 验收清单 |
| live-execution | 2026-12-12 22:46 +08:00 | 真实执行定向回归 | 7. 节 | 用户本轮授权、1238 / 1431 | 0.8.0 本地增量，macOS / APFS | 见 live-execution 验收记录 |
| live-40 | 2026-12-13 08:41 +08:00 | 实机收据、冷启动与补丁确认复验 | §7 | 本轮授权、AC-04～10 | 0.8.0 / Apple Silicon / APFS | reg40、iso40、labelReview40；见 live-execution 记录 |
| v1.2-design.1 | 2026-12-13 10:53 +08:00 | 增加审阅、跨群定位、技能及低资源回归（待实施） | §8 · CASE-35～45 | [需求 v1.2 · 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[本版设计](../.talking-us/20261213-1053-swarmbot-开发设计文档.md) | 0.8.0 / live-40 · macOS arm64 | 仅 S-06 原件复核，产品待验 |
| v1.2-design.2 | 2026-12-13 11:18 +08:00 | 增加八项反例的验收判据与阻断位置 | §8 · CASE-35～45 | [需求 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[独立评审修订](../.talking-us/20261213-1118-swarmbot-开发设计文档.md) | live-40 / macOS 27.0.1 arm64 | 小样本和机制复核，新增产品用例均未实跑 |
| v1.3-design.1 | 2026-12-13 14:10 +08:00 | 新增 CASE-46～58，区分原版、协作、旧兼容及性能基线 | §9 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md) D-13～15 · [完整开发设计](../.talking-us/20261213-1410-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / SwarmBot 0.8.0 + live-40 源码，macOS arm64 | 静态对账；所有候选用例待执行 |
| v1.3-design.2 | 2026-12-13 14:42 +08:00 | 新增交接、停止、分支与原宿主反例 | §9 · CASE-59～69 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[独立复审修订](../.talking-us/20261213-1442-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / S 05ba3ff6，macOS | 计划已对照源码，产品未验 |
| v1.3-design.3 | 2026-12-13 14:58 +08:00 | 增补 CASE-70～76 | §9 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[复核 §13.1](../.talking-us/20261213-1458-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 独立回执逐项对源，未实施 |
| v1.4-design.1 | 2026-12-13 16:24 +08:00 | CASE-42/43/49/54/58 等反向核验无依赖 | D-16 · REQ-10/11 | [需求 v1.4](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 用户确认，文档修订，产品未实施 |
| v1.5-design.1 | 2026-12-14 09:31 +08:00 | 随 D-17 修订 CASE-42/44/54 为零预装（无 ego-browser/ego-lite/ponytail）与个人环境零触碰反向核验 | D-17 · REQ-10/11 | [需求 v1.5](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | 同上 | 用户确认，进入第 1 期实施 |
| Fusion-Unified | 2026-12-13 20:40 +08:00 | 统一界面回归 | §10 | 用户纠正原生功能归属 | macOS arm64 · 6744099b 增量 | 37 项测试、解压真窗；非全量验收 |
| iss01-iss02-fix | 2026-12-23 22:11 +08:00 | 修复 ISS-01（补齐并打包 `pi-bridge.mjs`、`-e builtin:mcp`、`peer.rs` Streamable HTTP 握手/Schema）与 ISS-02（`SoloOptions.tsx` `<label>` 改为 `<div>` + `aria-labelledby`）；补回归单测并重打包安装 | §10 / `SoloOptions.tsx` / `swarm-adapter` / `peer.rs` | 全量验收报告 `ISS-01`/`ISS-02` | `HEAD=778c33365` 本地未提交；`/Applications/SwarmBot Fusion.app` (`swarmbot` `ec394c94`, `pi-bridge.mjs` `0a9b540f`) | 定向 Vitest 16 项 + Cargo 2 项 + `check.mjs` 全绿；纯后台隔离真模型复跑 `TC-04/05/12/15/16/17` 6/6 PASS（总计 35 PASS / 0 FAIL / 1 BLOCKED，保留 `TC-36` 未授权压测边界） |
| p2p3-hardening | 2026-12-23 22:38 +08:00 | 收敛审查 P2/P3：`pi.ts` 带桥 `ask` `--tools` 去 `bash,edit,write`、`pi-ask-guard.ts` 初始化即清 `PI_BOT_ALLOWED_BRIDGE_TOOLS`、`.soloOptions` 加 `position: relative`、`peer.rs` 先鉴权后检 `Transfer-Encoding`(501)/`Content-Length`(400/413)/短读(400)、JSON-RPC 非法 `id`(-32600) 且 `tools/call` 不复用 JSON-RPC `id` 作幂等键、`peer_hot_swap` 补 `expectedEpoch`/`expectedRunId` | `pi.ts` / `pi-ask-guard.ts` / `Integration.module.css` / `peer.rs` | 独立只读审查 `7632db97` | `HEAD=778c33365` 本地未提交；`/Applications/SwarmBot Fusion.app` (`swarmbot` `21e490be`, `worker.mjs` `caaeb4f6`, `pi-ask-guard.mjs` `e0cf1852`, `pi-bridge.mjs` `0a9b540f`) | `check.mjs` OK + Vitest 16/16 + Cargo 2/2；纯后台真包冒烟：`SoloOptions` `model`+`reasoningEffort` 均 `expanded=1, inSoloOptions=true, soloPos=relative`；`ask`/`plan` 带桥 `pi` 调 `peer-chat-agy` 双双 `completed`；零抢焦点/零污染/零残留 |
| p3-final-polish | 2026-12-24 07:32 +08:00 | 清零复审 `c50a6ebf` 4 项 P3：`pi-ask-guard.ts` 锁定初始化态防空串/重设提权、`pi.ts` `PI_DENIAL_PATTERN` 纳 `UNKNOWN_MODE_BLOCKED` 并对称能力/note 文案、`peer.rs` 纯数字 `Content-Length`/双鉴权头冲突 401/缺或非字符串 `method` 返 `-32600`/双入口 `arguments:null` 归一 `{}`、补全 3 份测试微补点 | `pi-ask-guard.ts` / `pi.ts` / `peer.rs` / 3 测试文件 | 独立只读复审 `c50a6ebf` | `HEAD=778c33365` 本地未提交；`/Applications/SwarmBot Fusion.app` (`swarmbot` `69883140`, `worker.mjs` `a40c152a`, `pi-ask-guard.mjs` `0b0e95e8`, `pi-bridge.mjs` `0a9b540f`) | `check.mjs` OK + Vitest 16/16 + Cargo 2/2；`task-504` 纯后台真包 3/3 PASS（`SoloOptions` + `ask`/`plan` 带桥调 `peer-chat-agy`）；`focusStolen=false`, `hostDiffs=0`, `lingeringProcesses=0`, `pageErrors=0` |
| startup-agent-detect-and-gui-commands | 2026-12-24 09:31 +08:00 | 实现初次安装自动全量探测本机可连接 Agent（Rust `cli_path` 补系统 PATH + 全 6 类引擎 `WorkbenchOnboarding` 隔离健康探针 + 安全 `autoWire` + 原生 Agent 限流并发探测 + 首次扫描结果卡片 + 首页全量 `QuickTools` + Bot 管理重扫入口）及全 Agent 斜杠命令应用内图形化交互（`swarmAgentAuth.ts`、`SlashCommandDialog.tsx`、`commands.ts` 真实 CLI `--help` 发现，彻底消除 `/login` 等命令自动劫持黑框终端） | `admin.rs` / `ops_v2.rs` / `swarm-adapter` / `swarmBridge.ts` / `swarmAgentAuth.ts` / `StartupAgentScanModal.tsx` / `SlashCommandDialog.tsx` / `SessionPane.tsx` | 用户需求及确认 A1/A2 | 本地未提交；`/Applications/SwarmBot Fusion.app` (`SwarmBot Fusion` `b901c246`, `swarmbot` `944c83b8`, `swarm-terminal` `a2cb1746`, `worker.mjs` `4914d2e4`) | Cargo `workbench_v5_contracts` 7/7 + clippy 零告警 + Vitest 34/34 + `check.mjs` OK + `swarm-build.mjs`/`swarm-afterPack.cjs` 通过 + 独立双轮审查 PASS + `task-316` 纯后台隔离真包 **13/13 PASS**（冷启 12.96s 自动上线 6 原生 Agent + 自动建 5 默认 Bot，Pi/Antigravity `/login` 图形化且 `native-terminal=0`，`focusStolen=false`, `hostDbUnchanged=true`, `pageErrors=0`, `lingeringProcesses=0`） |
| cross-agent-handoff-resume | 2026-12-24 09:48 +08:00 | 实现跨 Agent 接力续聊：`copy_session` 支持校验 `local_solo` 的可选 `targetAgent` 派生新本地会话并清空旧 `solo_profile`；`solo_selection` 与 `send` 允许合法本地单工具中途切换（仍锁死 `chat/plan/ask` 禁提权）并立即作废旧原生 `--resume` 句柄防 `A→B→A` 丢上下文；前端所有扫描历史与普通单工具会话底部提供输入框与 Agent 切换器（切引擎重刷模型目录与真实 `/` 命令，历史页 `/` 命令不误派生，首条发送保留草稿，多 Agent 气泡独立署名） | `inbox.rs` / `config.rs` / `workbench.rs` / `run.rs` / `index.tsx` / `SessionPane.tsx` | 用户跨 Agent 接力续聊需求及确认 A1 | 本地未提交；`/Applications/SwarmBot Fusion.app` (`SwarmBot Fusion` `b901c246`, `swarmbot` `37022cc6`, `swarm-terminal` `a2cb1746`, `worker.mjs` `4914d2e4`) | Cargo `workbench_v5_contracts` 7/7 + clippy 零告警 + Vitest 35/35 + `bug_guard` OK + 独立审查及增量复核 PASS + `task-433` `swarm-build.mjs`/`swarm-afterPack.cjs` 通过并安装至 `/Applications`（7 项资产 SHA-256 一致） |
| group-no-owner | 2026-12-24 21:20 +08:00 | 群聊取消群主：未 @ 消息广播全部已启用成员，各 Bot 按职责自主判断（`[PASS]` 记为未参与、不出气泡），多人回复不汇总，全员未参与给一行提示；旧群原群主按普通成员参与（不改表）；修复群主 JSON 严格解析整轮失败、单成员失败即不收尾、成员错误重复显示、`@scope/pkg` 被拒收；前端移除群主选择/徽标/拦截，头像显示成员本轮状态，进度改为状态行 | `run.rs` / `config.rs` / `workbench.rs` / `SessionPane.tsx` / `GroupFields.tsx` / `manage/index.tsx` / `TopologyTab.tsx` / `inboxModel.ts` / `words.ts` / `labels.ts` / `Workbench.module.css` / `design.md` R7 | 用户需求及确认 A1/A2/A3 | 本地未提交；真包已重打并安装 `/Applications/SwarmBot Fusion.app`（`swarmbot` `6c5b9d17`、`worker.mjs` `64ee5092`，旧版备份 `/tmp/SwarmBot-Fusion.app.bak-202612242201`） | Cargo 定向 44/44 + clippy 零告警 + Vitest 56/56；**真包真模型实测**（antigravity、opencode，隔离数据目录，后台驱动）13 项中 12 PASS、1 BLOCKED（压测未授权）；真测另发现并修复：失败原因不可见（现附真实原因并脱敏）、[PASS] 原文落库、窄窗群名被挤、暗色错误文字偏暗、`editBot` 文案缺失、侧栏用例断言过时；codex/pi 额度用尽至 12-27、claude 本环境无响应，未覆盖这三类引擎；明细见 `.closed-loop/tasks/group-no-owner/test-report.md` |
| ui-craft-20261229 | 2026-12-29 10:55 +08:00 | 延续 Mira，修正额度横向溢出、分栏和对话输入，统一设置、通用弹窗与键盘返回 | §10.3 | 本轮界面优化确认稿及额度截图 | 本地 macOS arm64，渲染端及测试差异 bb884fb110e615c8 | [48 项记录](../.closed-loop/tasks/ui-craft-20261229/test-report.md)，有 3 项阻塞，未安装或发布 |
| mira-sessions-bots-20261229 | 2026-12-29 14:11 +08:00 | 逐项核对额度、选型、错误卡、工作区和 Bot | §10.4 | 会话、Bot 与终端补图确认 | macOS arm64 · [源码快照](../.closed-loop/tasks/mira-sessions-bots-20261229/source-ready.sha256) | [逐项实测](../.closed-loop/tasks/mira-sessions-bots-20261229/test-report.md) · 真实发信、供应商扫描及新建保存未验 |
| mira-trace-20261229 | 2026-12-29 15:20 +08:00 | 会话执行过程与群聊审阅 | §10.5 | 三张会话截图与确认稿 | 本地 macOS arm64 | [定向验收](../.closed-loop/tasks/mira-trace-20261229/test-report.md) |
| dsh-native-20261229 | 2026-12-29 16:02 +08:00 | DSH 本机凭据 | §10.6 | 继续修复确认 | 本机 macOS arm64 | [实测](../.closed-loop/tasks/dsh-native-20261229/test-report.md) |
| group-chat-v3-phase3 | 2026-12-30 12:41 +08:00 | 群聊路由、暂存与宿主 Diff 回归 | §10.7 | 已确认的群聊 v3 Phase 3 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase3/test-cases-report.md) |
| group-chat-v3-phase4 | 2026-12-30 13:39 +08:00 | 桌面群聊与附件联调 | §10.8 | 已确认的群聊 v3 Phase 4 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase4/test-cases-report.md) |
| group-chat-v4-phase1 | 2026-12-30 14:54 +08:00 | 原生线程恢复与真实用量 | §10.9 | 已确认的 v4 Phase 1 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase1/test-cases-report.md) |
| group-chat-v4-phase2 | 2026-12-30 15:40 +08:00 | 上下文投影和百轮回查 | §10.10 | 已确认的 v4 Phase 2 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase2/test-cases-report.md) |
| group-chat-v4-phase3 | 2026-12-30 16:22 +08:00 | 分工、去重与分支依赖 | §10.11 | 已确认的 v4 Phase 3 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase3/test-cases-report.md) |
| group-chat-v4-phase4 | 2026-12-30 17:12 +08:00 | 分级问候和最小文本替换 | §10.12 | 已确认的 v4 Phase 4 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase4/test-cases-report.md) |
| group-chat-v4-phase5 | 2026-12-30 18:18 +08:00 | 宿主验证、重开复用及性能对照 | §10.13 | v4 Phase 5 和 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase5/test-cases-report.md) |
| group-chat-v5-phase1 | 2026-12-30 19:45 +08:00 | 逐次响应计量、工具指纹与开销拆解 | §10.14 | 已确认的 v5 Phase 1 与 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase1/test-cases-report.md) |
| group-chat-v5-phase2 | 2026-12-31 10:25 +08:00 | 前置验收冻结、空改拦截与隔离行为测试 | §10.15 | 已确认的 v5 Phase 2 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase2/test-cases-report.md) |
| group-chat-v5-phase3 | 2026-12-31 11:00 +08:00 | 轻量结构化开放编码、最小反馈修复与七成降耗验收 | §10.16 | 已确认的 v5 Phase 3 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase3/test-cases-report.md) |
| group-chat-v5-phase4 | 2026-12-31 12:10 +08:00 | 共享缓存降读 93.42%、轻量附件问答与轻量独立审查 | §10.17 | 已确认的 v5 Phase 4 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase4/test-cases-report.md) |
| group-chat-v5-phase5 | 2026-12-31 14:40 +08:00 | 动态预算调度、暂存层 fail-closed 与十倍目标真模型对照 | §10.18 | 已确认的 v5 Phase 5 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase5/test-cases-report.md) |

## 10. 统一界面回归（本地试用）

### 10.18 动态预算调度、暂存层 fail-closed 与十倍目标真模型对照 · 2026-12-31

核验 `executionV5=true` 下 `budget.rs` 动态预算调度（`budgetV5` 8 字段白名单投影、确定性免 Tier-1 路由、按扇出+预测成本排序、`max_total_tokens` 耗尽前置止损及 `partial` fail-closed、`needRead`/`repair` 实时余额门禁）、三处无硬编码通用证据窗口（附件聚焦与全文总结/弱命中回落、超长单行严格 `≤cap`、`ExactSha` IDF 唯一锚点 `~1,100 B` 与 v4 `4,096 B` 兼容、审查/补读 Diff+整词符号分层窗口），以及 `overlay.read_paths`/`net_changed_paths` fail-closed（`UNSAFE_PATH` 零回落基础目录、`WORKSPACE_STOPPED` 留账零二次调用）。

定向回归入口：`cargo test --offline --locked --lib workbench::run::`（43/43，1 ignored）、`workbench::router`（5/5）、`workbench::activity`（4/4）、`workspace::cow_sandbox`（4/4）、`cargo test --offline --locked --test workbench_v5_contracts v5_phase5_ -- --test-threads=1`（2/2）及 `v5_phase2..4_`、`cow_isolation_contracts`（7/7）、`group_contracts phase3_`（2/2）、`workspace_contracts gates_and_budgets`（1/1）、桌面 `vitest`（37/37 + `swarm-group-history.dom.test.tsx` 2/2 PASS）与 `tsc`（0 错误）。TodoNotch 隔离副本（Pi `deepseek/deepseek-flash` `low`，停用 Codex，Claude 暂缓）实测：五轮受控 `v5p5` 中位 **`7,356` Token** `[7,234–7,761]`（较同批 `single` `92,949` **−92.09% / 12.64×**，其中 `run1single r2` 真实失败、`single` 为 `14/15` 外部 `2/3`；未缓存输入+输出 `3,926` vs `34,209` **−88.52%** 距极致 `90%` 差 `1.48%`；较 `v4` `36,624` **−79.91%**，较 Phase 4 `15,426` **−52.31%**，0 工具，15/15 严格通过，3/3 外部 `64c4a54` 41 项 XCTest 0 失败，提速 `2.47×` 未达极致 `6×`）；开放单文件 `v5p5` 中位 **`1,718` Token** `[1,553–3,998]`（较同批 `single` `23,594` **−92.72% / 13.73×**，须并列披露同批 `open1..3single` 为 `0/3` 失败且 `0086b8eb9f62` 未改，对照 Phase 3 通过 `solo` `15,846` 为 **−89.16%**，3/3 外部 12 项 XCTest 0 失败）；受控+开放同批合并 **`416,469 → 29,620`（−92.89% / 14.06×）**，替换 Phase 3 通过 `solo` 后为 **`381,831 → 29,620`（−92.24% / 12.89×）**；`probe_shared_cache_90pct` 降幅 **`94.44%`**（72 逻辑 / 4 物理 / 64 命中 / 4 单飞合并）。保留 `[P4-5]`、`[P5-6]`（A20/B20/C10/D5 未跑）与 Claude 暂缓披露。详见[验收报告](../.closed-loop/tasks/group-chat-v5-phase5/test-cases-report.md)与[实测报告](../.closed-loop/tasks/group-chat-v5-phase5/performance.md)。

### 10.17 共享缓存降读 93.42%、轻量附件问答与轻量独立审查 · 2026-12-31

核验 `executionV5=true` 下 7 维共享只读证据缓存、Singleflight 单飞合并、原地 `UPDATE` 摘要失效、`read_overlay_or_cached_file` 暂存删改/禁读/凭据拦截、`L0` 宿主单事实直答、`L1` 轻量附件问答（`≤8 KiB` 全文保留与英文双事实守卫）与 `lightRequest="review"` 独立审查（`needRead` 单次补读封顶 2 次、双次 `ok=false`/`partial=true`、`stopReason==='length'` 确定性失败留账、禁 `chat` 越权与禁执行者自审）、`Checkpoint.acked_evidence` 向后兼容及按成本换新。

定向回归入口：`cargo test --offline --locked --lib workbench::run::`、`cargo test --offline --locked --test workbench_v5_contracts v5_phase4_ -- --test-threads=1`（含 12 并发 HTTP MCP 与原地 `UPDATE` 失效）、`cargo test --offline --locked --test cow_isolation_contracts` 及桌面 `vitest`（`swarm-group-history.dom.test.tsx` 兼容 `<ol><li>` 渲染，2/2 PASS）/`tsc`。TodoNotch 隔离副本（Pi `deepseek/deepseek-flash` `low`，停用 Codex，Claude 暂缓）交替实跑三组五轮共 45 轮（9/9 外部 `64c4a54` 41 项 XCTest 0 失败）：`v5p4` 中位总 Token **`15,426`** `[13,198–15,927]`（较单人 `107,358` **−85.63%**，较 `v4` `31,776` **−51.45%**，0 工具，T1 附件 `11,264→2,228` **−80.22%**，T5 审查 `14,782→5,712` **−61.36%**）；`probe_shared_cache_90pct` 为 `76` 逻辑/`5` 物理/`66` 命中/`5` 单飞合并（**−93.42%**，去 16 次 `needRead` **−91.67%**）；`all-calls.csv` 67 行合计 `970,219` Token，`TRACE_6DIM_MISMATCHES=0`、`SHELL_TOTAL=0`。详见[验收报告](../.closed-loop/tasks/group-chat-v5-phase4/test-cases-report.md)与[实测报告](../.closed-loop/tasks/group-chat-v5-phase4/performance.md)。

### 10.16 轻量结构化开放编码、最小反馈修复与七成降耗验收 · 2026-12-31

核验 `executionV5=true` 下无需预设目标 SHA-256 的单文件结构化编码路径：Swift/Rust/TS 1:1 字节掩码锚点定位（含 `insert_before` 保护前置文档注释、字符串插值、原始串、模板串与 Rust 生命周期）、4 类结构化操作（`insert_before`/`insert_after`/`replace_range`/`replace_symbol`）、单层 `json` 围栏剥离与相对缩进对齐、非法字段/越界锚点/凭据/空改拦截、前置条件不足 0-Token 回退原生 CLI、可修缺陷至多 1 次最小脱敏反馈修复与双响应 6 维计量合并、非可修错误（0 用例/`P1` 篡改/超时/取消）零修复重试、单轮 `preverified` 消除重复 `swift-test`、显式 `FileSha256` 走 `ExactSha` 及 `executionV5=false` 无损回退 v4/v3/旧广播。

定向回归入口为 `cargo test --offline --locked --lib workbench::run::`、`cargo test --offline --locked --lib workbench::activity`、`cargo test --offline --locked --test workbench_v5_contracts v5_phase3_ -- --test-threads=1` 与桌面 `vitest` / `tsc`。隔离真模型验收统一使用 Pi `deepseek/deepseek-flash`（`low`，停用 Codex，Claude 暂缓）在 TodoNotch `7d7ed89` 交替实跑 3 轮单人与 3 轮 v5 群聊开放式编码并经外部独立 `64c4a54` XCTest 复核：v5 群聊中位总 Token **`1,499`** `[1,337–2,375]`（1 响应 / 0 工具 / `inputTokens=988`），较本批单人 `15,846` 降低 **90.54%**、较 Phase 2 单人基线 `22,509` 降低 **93.34%**、较 Phase 2 群聊完整 CLI 基线 `17,309` 降低 **91.34%**，严格正确率 **100%**（3/3 vs 3/3），`SHELL_TOTAL=0`、`TRACE_6DIM_MISMATCHES=0`。详见[验收报告](../.closed-loop/tasks/group-chat-v5-phase3/test-cases-report.md)与[性能报告](../.closed-loop/tasks/group-chat-v5-phase3/performance.md)。

### 10.15 前置验收冻结、空改拦截与隔离行为测试 · 2026-12-31

核验 `executionV5=false` 下扩展验证器 `GATE_UNPROVEN` 拒绝、v4/v3/旧广播回退、历史记录重开不补造，以及切换 `executionV5` 后的 `swift-parse` 收据与 `completed_work` 零调用复用兼容。开启 `executionV5=true` 后，逐项验证 `P0` 空修改（`NoChanges`）与 `AC-08` 越权文件修改阻断、`P1` `Package.swift` 与 `Tests/` 基线篡改及新增 `XCTSkip`/`skipped`/`todo` 阻断、`P2` 剥离多语言注释与字符串/原始串/模板串后的声明签名核验（兼容中文无空格紧邻 URL 及 Rust `<'a, 'b>` 生命周期）、`ReplaceRun` 与无暂存 `peer_call` 防绕过、`P3` 私有 `0700` APFS 克隆注入临时边界 XCTest（不污染真实工作区、拦截中间软链逃逸）、0 用例匹配防假绿、脱敏编译错误与断言失败分类、`stop.sock` 取消出清，以及 `SessionPane.tsx` + `GroupMessage.tsx` 对通过/失败两态宿主验证消息的双语渲染。

定向回归入口为 `cargo test --offline --locked --lib workbench::run::`、`cargo test --offline --locked --test workbench_v5_contracts v5_phase2_ -- --test-threads=1` 及桌面 `SWARM_GROUP_HISTORY_CAPTURE=.../.closed-loop/tasks/group-chat-v5-phase2/group-render.json ./node_modules/.bin/vitest run tests/unit/renderer/swarm-group-history.dom.test.tsx`。真实模型验收统一使用本机已认证非 Codex、非 Claude 模型 Pi `deepseek/deepseek-flash`（`low`）在隔离 TodoNotch `7d7ed89` 副本交替实跑单人与群聊开放式编码并经外部独立 `64c4a54` XCTest 复核，详见[验收报告](../.closed-loop/tasks/group-chat-v5-phase2/test-cases-report.md)与[性能记录](../.closed-loop/tasks/group-chat-v5-phase2/performance.md)。

### 10.14 逐次响应计量、工具指纹与开销拆解 · 2026-12-30

核验 `executionV5` 默认关闭、非法类型拒绝、中途切换、重开读回与 v4/v3/旧广播回退。开启观测后，逐项比对 Pi 原生 `.jsonl` 会话记录与工作台 `finished` 事件（`RunEvents`、`DirectSnapshot`、`GetBotRuns`）的逐次响应输入/读缓存/输出/推理/总 Token、工具起止时序及返回字节；校验受控轻量路径单次响应、累计引擎不伪造单次明细、异常退出或配额错误（`exit=0` 且 `stopReason=error`）强制标记 `partial=true` 与 `failed=true`、64 KiB 路由帧不挤占以及 `GetBotRuns` 错误范围零事件返回。

定向回归入口为 `cargo test --offline --locked --lib -- workbench::activity workbench::run::native workbench::run::dispatch workbench::run::execution workbench::router`、`cargo test --offline --locked --test workbench_v5_contracts -- --test-threads=1 workbench_bot_session` 及桌面 `vitest run tests/unit/swarm-adapter/trace.test.ts tests/unit/process/swarmBridge.ipc.test.ts`。真实模型开销归因在隔离 TodoNotch 副本交替实跑单人与 v4 群聊开放编码、五轮受控链及无工具/SDK 四档同输入校准，详见[验收报告](../.closed-loop/tasks/group-chat-v5-phase1/test-cases-report.md)与[实测分析](../.closed-loop/tasks/group-chat-v5-phase1/performance.md)。

### 10.13 宿主验证、重开复用及性能对照 · 2026-12-30

按 API §22 分别从普通群消息、任务计划和授权文件查询进入。两个成员修改不同文件时确认宿主只检查一次，重开后重发应引用原成功轮。更换命令、内容、授权或群不得误用旧收据。检查失败应能定位错误，工作树必须保持原字节。审阅和纯读取不应冒充写入，重试和替换不能绕过整轮门禁。

定向入口为 `cargo test --offline --locked --lib -- workbench::run::verification`。具备 Xcode 时另跑 `cargo test --offline --locked --lib -- --ignored workbench::run::verification`，只解析已有 Swift 源码。使用含真实群消息的 `SWARM_GROUP_HISTORY_CAPTURE` 运行 `tests/unit/renderer/swarm-group-history.dom.test.tsx` 检查双语标签和 Diff 折叠，格式见[命令记录](../.closed-loop/tasks/group-chat-v4-phase5/commands.md)。其余工作台、CoW、群聊、工作区与审阅契约及真实模型分组见[验收记录](../.closed-loop/tasks/group-chat-v4-phase5/test-cases-report.md)。收费模型不纳入日常自动测试。TodoNotch 的历史改动回放和正式跨项目基准分开记录，保留原有两档指标及未达标项。

### 10.12 分级问候和最小文本替换 · 2026-12-30

从工作台 UDS v2 发送 8 人问候，分别检查预设标识、授权模型的 4 次独立回复、原生回退、待命名单、工程工具数、会话与沙箱。轻量真实问候目标为总 Token 小于 2,000 且用时不超过 2 秒，混合工程指令必须走工程任务。用同一公开文件、模型和授权检查完整 CLI 与受控修改，核对目标字节、范围、门禁、实际用量和原子合回。继续覆盖摘要不符、预算超限、点名重复、历史总结、两种任务计划及失败回执。

定向单测可运行 `cargo test --offline --locked --lib -- workbench::run::execution workbench::run::context workbench::router`，配合原有工作台、CoW、群聊、审阅和桌面 Worker、策略及桥接契约。按授权另跑真实模型。详见[本轮报告](../.closed-loop/tasks/group-chat-v4-phase4/test-cases-report.md)。

### 10.11 分工、去重与分支依赖 · 2026-12-30

在私有工作台实例使用相同真实模型、成员、公开 semver 文件、权限和提示，对照原派发与新派发。检查单主责、指定先后顺序、文件归属、重复发送、按 SHA 核验后跳过和强制独立审查。额外检查两个无依赖的写任务与只依赖其中一个的只读成员，记录真实运行时间和继承的版本。

定向入口为 `cargo test --offline --locked --lib -- workbench::run::dispatch workbench::router workspace::cow_sandbox` 及受影响的 CoW、群聊、Peer、替换和桌面桥接契约。覆盖成环、权限交集、末阶段越界、旧版本分叉、账号预算拒绝、未取得终态时阻止再次扣费。真模型须有单独授权。见[本轮报告](../.closed-loop/tasks/group-chat-v4-phase3/test-cases-report.md)。

### 10.10 上下文投影和百轮回查 · 2026-12-30

对照采用隔离工作台 UDS v2 和公开 npm 文档，固定模型、成员、点名、五份附件及五轮任务，关闭原生复用以单独测量组装收益。核对 CLI 中的实际用户消息字节、当次 Token、历史读回与耗时。验收要求宿主字节至少下降 60%，指定事实全部正确。原生恢复另以百轮问答、重启、从第 100 轮分叉和深层附件回查验证。只在已有真实模型扣费授权时运行。

定向单测入口为 `cargo test --offline --locked --lib -- workbench::run::context workbench::run::native`。覆盖撤权、版本、点名与指定轮次取并集、完整原文回查及用量。对已有索引、无索引和内容过期的公开文件单独验证。受影响的 CoW、群聊、附件、桌面适配器、桥接契约及实测范围见[验收报告](../.closed-loop/tasks/group-chat-v4-phase2/test-cases-report.md)。

### 10.9 原生线程恢复与真实用量 · 2026-12-30

从桌面工作台 UDS v2 入口使用私有数据目录和真实 Worker，以公开 semver ISC 许可文本做同一成员连续十轮问答。核对九次恢复、第五轮后重启、对应冷启动十轮、逐响应计量、同项目双群和单 Bot 隔离、切换权限、CoW 冷启动、超额拒绝、停止和两项回退开关。已付费模型调用不能当常规单测自动执行。

定向入口为 `cargo test --offline --locked --lib -- workbench::run::native workbench::router`，配合 workbench_v5_contracts、group_contracts、cow_isolation_contracts 受影响用例。在 desktop 目录执行 `node swarm-adapter/build.mjs`、`node swarm-adapter/check.mjs` 及适配器、IPC 与拓扑的定向 Vitest。实测范围和缺口见[本轮报告](../.closed-loop/tasks/group-chat-v4-phase1/test-cases-report.md)。

### 10.8 桌面群聊与附件联调 · 2026-12-30

在项目根运行下列三个既有契约可联调桌面，依赖本机 macOS、APFS、Node.js（含 node:sqlite）、桌面工程已安装的 Electron 与 esbuild。普通测试默认不启动窗口。

```sh
SWARM_PHASE4_DESKTOP=1 cargo test --offline --locked --test group_contracts --test cow_isolation_contracts -- --nocapture --test-threads=1 phase3_social_rollcall phase3_turn_overlay_staged daemon_fixed_mcp
```

GroupA 核对 50 个序号、同序号双气泡、连续触顶、切群和分叉。OverlayDAG 核对折叠卡片和逐文件精确原文。BoundV3 核对六人问候、待命、单派、中文标点冲突拒绝、工作区与本机附件、超限、删除再添加、跨群误用、CoW 全文和重开。每次校验 SQLite 完整性和外键数。详细命令及证据见 [Phase 4 报告](../.closed-loop/tasks/group-chat-v3-phase4/test-cases-report.md)。

### 10.7 群聊路由、暂存与宿主 Diff 回归 · 2026-12-30

沿用 `group-no-owner` 的无群主交互。未点名时默认按意图派发，关闭新引擎后恢复原广播行为。用 `cargo test --offline --locked --test group_contracts --test cow_isolation_contracts` 验证问候零沙箱、路由降级、连续两阶段停滞、回退再开启、阶段继承、并行冲突、中途停止、撤回到轮初内容及宿主补丁读回。真实 SQLite、APFS 和 UDS 配合隔离测试 Worker 验证。外部模型效果、Electron 卡片与安装包不在该验证范围内。

### 10.6 DSH 原生凭据回归 · 2026-12-29

在现有官方 DSH 配置下检查模型选择、真实问答、重开续聊、原失败卡、原生和启动凭据模式的目录检测。确认没有未请求的重试、密钥回显及临时目录残留。 见[实测记录](../.closed-loop/tasks/dsh-native-20261229/test-report.md)。

### 10.5 会话执行过程与群聊审阅 · 2026-12-29

从当前分栏右上角「…」打开文件、变更、协作拓扑、运行收据、我的 Bot 或添加成员。底部群设置保留。用已有群的两位成员执行只读任务，核对独立状态、用时、工具折叠详情和重开后的归属。宽窄窗口分别核对节点、连线、总数、选择与复位，未采集与实测零值分开显示。

### 10.4 会话与内联工具命令 · 2026-12-29

- 额度在工作台连接时检测一次，此后每 180 秒更新。打开弹窗只读快照。切换会话时优先显示该模型的 5 小时已用比例，其次为 7 天。无匹配窗口显示虚线环。
- 已选型号跟随当前分栏。Pi 的 `/model`、`/login` 和 `/settings` 都能从新会话和已有会话处理。空状态保留工作区和消息框，移除通用 Shell 按钮和下拉菜单。检查返回对话、Esc、方向键、切栏进程回收和未识别命令拦截。
- 已有失败记录显示原因、来源、详情及允许的操作。右侧查看项目文件、Git 行差异和产物。头像提供智能体、模型、用量与额度、外观与语言、应用与更新、设置入口。
- Bot 检查区分可用、不可用和待验证。创建时可选本机智能体或直连模型。外部服务调用和持久化受现有配置及用户授权限制，详见[36 条用例](../.closed-loop/tasks/mira-sessions-bots-20261229/test-report.md)。

### 10.3 界面优化与额度边界 · 2026-12-29

本地预览沿用 AionUi 的页面和控制器，保留 Mira 明暗主题、工具来源及会话归属。对照材料不含用户聊天正文。核对入口见[设计清册](../design.md)、[前后截图](../shots/ui-craft-20261229/index.html)和[逐页检查](../design-review.md)。

| 功能 | 验收动作及结果 | 证据 |
|---|---|---|
| 额度 | 1209 × 843 逻辑窗口下，四行与六行的来源按钮完整可见。过矮窗口由浮层统一负责纵向滚动。检查详情返回和 Esc。 | [四行](../shots/ui-craft-20261229/after/desktop-quota.png) · [六行](../shots/ui-craft-20261229/after/desktop-quota-all.png) |
| 对话 | 当前项目已有历史只读核对。分栏上翻后可回底，Pi 的斜杠菜单来自实际工具，退出没有发送。 | [TC-04 至 TC-08、TC-42](../.closed-loop/tasks/ui-craft-20261229/test-report.md) |
| 导航、按钮与弹窗 | 搜索命中、无结果、清除恢复。手动创建菜单支持方向键和键盘关闭。320 × 600 展开高级配置仍可取消。 | [按键记录](../shots/ui-craft-20261229/after/keyboard-journey.json) · [窄屏](../shots/ui-craft-20261229/after/advanced-320.png) |
| 设置与登录 | 语言、字重、滑块及开关有读屏名称，系统与登录页共用语言选择。隔离账号正常登录、进入外观、返回聊天及退出。未登录直接打开时记录到 401 和 415。 | [读屏记录](../shots/ui-craft-20261229/after/labels.json) · [表单操作](../shots/P09/interaction.json) |
| 定向回归 | 44 个文件的 423 项测试中 412 项通过。旧 Aion CLI、设置说明和旧品牌标识的 11 项失败均在改动前复现。类型诊断从 18 项降到 10 项。格式检查 8 个文件、Lint 警告 26 项与改前一致。 | [构建与差异记录](../.closed-loop/tasks/ui-craft-20261229/verification.json) |
| 边界 | 已有群聊无样本，帮助弹窗只能核对组件，三轮审查后的小项增量由主会话自审。网页四档检测 15 页，60 个文档无横向溢出。独立视觉门禁仍有阻塞。 | [检查结果](../.closed-loop/tasks/ui-craft-20261229/design-check.json) |

预览包位于 `desktop/dist-ui-20261229/mac-arm64/SwarmBot Fusion.app`，未签名。已验证 147 个渲染资源与构建输出逐字节一致，并实测启动、外观弹窗和返回聊天。没有覆盖安装版、提交、推送或发布。

### 10.1 工具目录、入口与历史补验（2026-12-13）

- 工作台的 Bot 管理、协作群聊各占一行；保留原 AionUi 首页、助手和定时入口。工作区弹窗明确区分空状态与已有项目，继续使用系统目录选择和原有扫描链。
- 独立工具标签通过对应适配器查询本机全局模型目录，不从其他工具借用模型参数。打包 Electron 实测读取 Pi 127、Cursor 11、Codex 9、Claude Code 6、OpenCode 11、Antigravity 8 个条目（不是模型调用验收；部分工具目录包含其配置或静态别名）。Antigravity CLI 不承诺独立可调的上下文档；工作台只给工具实际支持的选项。聊天面板可选只读、规划、询问，不向模型开放后台自动写入；项目专用配置及交互授权在原生终端。使用本机工具配置路径，不能借环境转发跨工具密钥。
- Codex `.jsonl.zst` 读回真实测试项目 2 条（修前 0 条），在独立桌面实例中由原项目扫描入口可见。Cursor 另一实际项目读回 2 条 CLI 记录；Cursor SDK 的 2 条索引仍不能用 CLI 续聊。OpenCode 和 Antigravity 实际样本的正文分别读回 1、4 条；Claude Code 尚缺可读的完整有效样本。扫描和“可续聊”标志不等于该工具已完整续聊并成功回答。
- Pi 在打包桌面真窗口展示原生命令，隔离终端执行 `/model` 到达选择界面。空白 HOME 的验收窗口没有登录，不作为用户原配置丢失的证据。Codex `0.177.4` 在旧受控 Rust 入口实跑一条只读任务成功，此结果不能替代新版六工具的实际模型任务或原版/插件全量对账。

### 10.2 前次回归

新窗口默认进入原生新会话；原生助手、定时任务、设置的模型、技能、工具和外观均已打开检查。切到三栏再返回，工具草稿与上下文隔离。解压包已验原首页及三栏；5 个定向测试文件 37 项通过。部分 Agent 显示未检测，未逐工具执行模型任务；不将入口可见等同全能力通过。此前 Pi 原命令与项目记录样本、群主分工等证据在 .closed-loop/tasks/conversations。

## 9. 原版与全能力融合回归（v1.4-design.1 · 待实施）

**目标而非通过清单。** 现行离线和受控执行证据在 §6/7；原 CASE-01～45 只继承未冲突的业务断言，UI 驱动换原 AionUi 真窗。§8 的 G1/G2、H1/H2、C1/C2 继续适用，旧拟 v4 验证不替代 v5。按 [设计 §12](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) 与 [需求 §6](../.talking-us/20261213-1624-swarmbot-详细需求文档.md) 追踪，接口 [§11](api.md) 和库 [§11](database.md) 同为 v1.4-design.1。只执行受影响入口，不运行全量套件。

### 9.1 证据规则

- 每项分别登记：原提交/构建、源入口和内部操作、操作者/可见条件、输入来源与许可、候选入口、预期与实际、拒绝/失败副作用、重开读回、证据路径、状态。状态仅“已验通过 / 不一致 / 未实现 / 未验证”；上游不能做的组合以原限制和候选同等拒绝对证。只验按钮、端口、模拟回答或静态计数不能打勾。
- S-11 按原路线和真实条件逐项展开原入口，包含权限、子窗口、快捷键、偏好、插件、后台、各状态与菜单内操作，不按 29 条显式路由封顶。S-12 按设计 §4 的 **6 主模型 + 24 管理 + 8 子任务**逐名四向核验；§5.1 的每字段依次创建、编辑、清空、导入、重开和实用；§5.2 七引擎乘五档按源逐格核对；Z-08～11 不算已被 38 项覆盖。
- 仅用本人已授权的隔离副本与真实样本。创建、派生或替换样本、故障注入、实装、远程、CLI 登录、模型和工作区写入分别待授权；个人安装只读保护，不为失败测试卸载或破坏它。无样本标未验。以下均是待执行步骤或拟测试位置，不是命令已跑的回执。

### 9.2 真实入口和针对性判据

| 用例 / 样本 / AC | 从哪里操作、复用何处 | 必须看到的事实与失败判据 |
|---|---|---|
| CASE-46 · S-11 · AC-01/27/30/31 | 完整原版和候选双击、首开、重开、深链、无 Bot/关闭/升级/失联。按原页逐项操作，留同窗对照与源码差异。 | 原生可输入和继续会话；Team 分栏/活动板、扩展、浏览器、命令、预览、原 SCM 写操作和确认未裁；原生不启动协作执行。原个人与旧离线各自重开。 |
| CASE-47 · S-03/12 · AC-03/04/13/32 | 管理、引导、只读导入、增删改；迁 tests/admin_contracts、group_contracts、settings_contracts。 | Z-02/03/04/11、26 项逐个缺失/false/0/null/上下界和相邻值，交叉引擎重名档、重复 ID、失效引用、禁用/认证不明、坏项、撤权；原设置不被读写，导入后有效项可用且源哈希时间不变。 |
| CASE-48 · S-01/02/12 · AC-05/06/32/33 | 从原会话明确委派、管理直派、测试派发与群聊分别投递；迁 tests/plan_contracts、comparison_contracts。 | Z-01、08 的名单同上下文只注一次，变化/空/关闭可见，单 Bot 不需建群；普通群先公开计划；点名仅目标，应对 IME、邮箱、@scope/pkg、跨群迟到回执。 |
| CASE-49 · S-04/09/12 · AC-04/08/24/25/33/36 | 逐适配器、档位、授权工作根和真实宿主检验 probe/start/事件/拒绝/取消；旧 live_cli.py 仅迁断言。 | 每次执行证据含真实引擎、模式、目标/实际模型、隔离和应用写账。认证未知、凭据串用、参数漂移与假终态必须失败；检查 warm、resume、过期回收和自定义项。 |
| CASE-50 · S-01/04/12 · AC-09/10/33 | 走全部 Peer 工具、命令桥、同步转后台、异步 all/any、跨引擎比较、交接后进程仍活。 | 验默认深度 3/上限 5、批 5/6、显式等待 10/11、UTF-8 8192 边界、同树异树、直接子槽和幂等；2～5 档只有一个任务多枝，不能把多枝误插成重复计划、回执未知自动换人。 |
| CASE-51 · S-04/07/12 · AC-07/10/34 | 同群双轮、异项目、跨目录子项，依次点停单节点、树、选轮、会话、项目和全部。迁 tests/recovery_contracts、v05_contracts。 | 根集合精确，停 A 后停 B（A 已暂停于文件提交），B 三秒内有受理/未决；无新许可、无孤儿/换代复活；取消回执先显示正在停止。检查未知、退避重开、依赖闭包、旧代迟到和不可逆拒绝。 |
| CASE-52 · S-07/10/12 · AC-11/12/16/28/29/34 | 画布卡片、标题跟随、紧凑、筛选、双向跳转、跨群搜索；沿 CASE-40/41、ui_contracts 行为。 | 0.35～2.5、节点避障、4 秒更新不抢焦点；同路径、同内容和旧页仍选对群轮，保护未读；撤权/断链不串流。空与查询失败分开。 |
| CASE-53 · S-04/06/07 · AC-08/09/17～20/26 | 原工作区与群工作区对照，沿 CASE-35～39、tests/{attachment,workspace,product}_contracts；先审后整份确认，再核手动 Markdown。 | 比较每枝 +1 −0 样本独立；五类门禁、范围/凭据、无 APFS、提交前撤权、同根并发、断电中断和重复确认；只补账不重写，Git 双组只读，未选内容不外发。 |
| CASE-54 · S-08/09/11 · AC-21～26/31 | 同开发意图走原生和显式协作；在无浏览器、无 `ego-browser`、无 `ponytail`、已有个人宿主软链及断网/升级中断情况下重开。 | 包内零预装 `ego-browser`/`ego-lite`/`ponytail`，零扫描改写个人宿主既有浏览器与软链；无额外开发拦截，不改变原生设置、权限或其它成员。 |
| CASE-55 · S-03/05/07 · AC-02/14/27 | 认证外部 HTTPS 断连、撤销、重放，IM 另核身份；迁 access/tests、webwatch；旧个人流程按 S-07。 | 重连只读、任务不中断，推送失败不改运行结论，IM 可信链未证不发；旧个人 0/1/10080/10081 分钟、12/13 项、冲突笔记、附件上限和补时不影响原定时。 |
| CASE-56 · S-07/12 · AC-14/32/35 | 预览清理、超窗整树、引导安装、自动偏好、手动更新、资源分块、重载、恢复。 | 活跃/未决/可应用/有引用及普通手动交付受保护。候选缺工具、签名、UI 块、协议或崩溃时保旧；有效重载核受影响任务取消及出清。只写独立根。 |
| CASE-57 · S-01/07/11/12 · AC-15/16/26/36 | R-01 原版增量和等价优化两组；逐轮追踪 Rust 正反入口到出清，沿 CASE-33/44。 | 同机逐次输入与 footprint，全进程、首次使用、空闲、峰值、回收统计；两指标改善超波动且无退化才报收益。无 IDE、旧 UI 或并行 TS 调度仍能运行。 |
| CASE-58 · S-07/12 · AC-07/14/19/34/36 | 隔离新库、旧副本、v4/v5 和未来版、重复迁移、锁冲突、未决许可重启；迁 tests/v05_contracts。 | 只在授权副本，校验 23 张业务及迁移表、索引、无外键，混版拒写；直派与群消息不混，重复操作唯一、无新增未授权副作用，历史缺证不补造。 |
| CASE-59 · S-11 · AC-01/30/31 | 两产品并存，检查 arm64 包清单、独立协议两种 provider 链、冷开/二次打开、无窗口启动、退出及更新失败。 | 原服务、锁、目录、默认协议及认证零变动。原始 URL 处理不能等价时单列差异，不能只核路由。 |
| CASE-60 · S-07/11 · AC-17/26/30/31 | 原生会话 A→B 项目回填时开协作，原选择器广播附件、切窄窗、退出再返回；分别核原 Team、原预览和群 diff。 | 原附件不入群、不抢焦点，原 Cmd 与群 F 键互不误发；无强制下载、富文本执行、旧项目或预览跨域复用。 |
| CASE-61 · S-12 · AC-31/32/33 | 无当前会话、无项目、只有一个 Bot 时直派/测试；再显式委派。检查 includeDisabled 缺省与 false、总关闭与单项停用、损坏设置。 | 独立轮可查/停/重访，不用假群或第二模型；模型不获管理权限。开关有效数、健康与执行分开，旧运行仍能等候与交接。 |
| CASE-62 · S-12 · AC-33/34 | 父下发同步/异步、批中部分拒绝、等待超过短窗口，直接子在途时 done，再 partial，子完成后 done；检查桥断开/写盘失败。 | 在途拒绝 done；partial 不启动终结倒计时，写失败保留前版。显式键同参重放仅一次、异参冲突；call/dispatch 命名空间独立，跟代等待不冒充完毕。 |
| CASE-63 · S-12 · AC-33/34 | 交接 failed 但退出 0，blocked 收尾超时，plan 与 ask 同样 denied；原生空响应分别有/无全部成功子任务。另测 Codex 旧完成事件、普通输出和本轮完整事件。 | 逐列核执行、交接、出清、发布；窄例外不变成通用放权。空响应只可回 partial；不能用旧计数跳过 90 s 等待，普通输出不续长宽限。 |
| CASE-64 · S-04/12 · AC-07/10/34 | 同一树中间节点分别普通取消与 cascade；父热换前后触发迟到退出、旧凭据提交与操作重放。 | 普通父退出收遗留子、不杀无关兄弟；cascade 含同物理根其它在途。热换移交不误杀，继任者能看到原子项；停止抢占后无新代发布。 |
| CASE-65 · S-04/12 · AC-07/10/34 | 已受理未认领、已认领未出站、已出站未 ACK、重载切换和同 actor 不同合法意图分别重开。 | 仅从未认领有资格初派；其余只对账，跨 actor 冲突也由状态 CAS 裁决。停止清单含未开始分支，不波及之后的独立轮。 |
| CASE-66 · S-01/06/12 · AC-09/10/33/36 | 单项跨引擎两分支，一成一败再单枝重跑，兄弟回执晚到，原版本历史与独立轮一起查。 | 两个 dispatch、槽、当前收据互不覆盖；一份计划、一轮汇总；不依赖 codex: 字符串筛选或群消息查独立运行。 |
| CASE-67 · S-12 · AC-33/34 | 会话跨目录两根、项目相同名、未归属记录；精确根查询带小 limit、事件首序断档、当前会话切换、项目批停。 | conv: 包含两根，物理根不越界；全树与普通列表语义不同，筛选、事件、统计和停止同一归属。未发送的流不推进游标。 |
| CASE-68 · S-04/09/12 · AC-08/09/33/36 | 同根同步父子、异步兄弟、池满、冷启动未知、用量等于/超过上限，试普通和替换路径。 | 祖先例外不免配额、不豁免兄弟或裸写；预警达到即提示，预算相等可结算、超限拒绝；池未证不得再次外发。 |
| CASE-69 · S-07/12 · AC-19/32/35 | 同版热重载、无效候选、UI 与服务不同版、取消历史写失败、成功切换后重查。 | 旧版警告和生效版本可见；无效不取消，有效逐项核收尾。重启未决发布与配置冲突仍保留，不复活旧运行。 |
| CASE-70 · S-01/12 · AC-05/09/33 | 跟踪一次群主计划→普通枝、比较枝、Peer 回程→汇总，重开核派发、槽、许可与收据。 | lead:planner 和 lead:summary 各至多一条，全部新运行有槽和代次；不同模型不共用 receipt_id，换代不覆盖兄弟。 |
| CASE-71 · S-07/12 · AC-19/33/36 | 无群无会话直派可写比较；查看两个独立提案、确认一个、丢响应重开；另测冲突、停止、撤权和换件。 | 无假群、无群锚、每枝原件可读；仅本人可申请整份一次，重放只读；独立轮不污染群搜索，未知禁止重发或 GC。 |
| CASE-72 · S-11 · AC-30/31/33 | aionrs、ACP、Antigravity 普通可发会话逐路点击；对照原 Team 两类列、只读、隐藏输入、窄窗与项目切换。 | 可用单聊各一个显式动作，当前会话卡不串；无协作槽的 Team 即使未传 teamSendMessage 也没有入口。原模型选择、Cron、发送和中断照旧。 |
| CASE-73 · S-05/11 · AC-02/31 | 从协作设置启停，核独立三静态文件、脚本依赖和 CSP，在受信 HTTPS 用一次码进入，断连重访，重开码再验证旧会话。 | 原 Web 和协作 Web 开关独立；旧码和过期会话无效；无桥、无配置泄露、无重复派工。超静态预算构建拒绝。 |
| CASE-74 · S-11 · AC-01/13/30 | 两种初始化先后顺序，开发/第二实例/测试/发行模式，检查目录、别名、协议归属、更新缓存和原装应用。 | 任何顺序不接管原根、原协议或旧数据；不靠重命名应用标题达标。 |
| CASE-75 · S-12 · AC-35 | 管理 UI 多块重组、缺块、混构建、不受信动作、错误签名、同 ABI 热切和不兼容整包重启。 | 同 ABI 资源能呈现完整操作，不止元数据，不执行返回脚本；非法候选不取消旧任务，合法显式重载按原规则核出清。 |
| CASE-76 · S-12 · AC-10/34 | 核默认通用槽创建入参、持久值、重启值及手动 ep.3→4、4→5；另验更严旧上限。 | 缺省新槽传 4，不误落底层默认 3；首代计入，最多到 4，不能把手动上限当自动次数。 |

**本轮只读样本复核。** 需求 S-06 的两运行仍分别有 `base-0`、`work-0` 与 `changes.patch`；原始补丁均为 2917 字节、SHA-256 `ee4c603c47f00b6375f3ebd83adbe55879d7d9c91b6b4cf03d02aefd395cdda9`。分别移除新侧第 2 行后均与对应旧侧 38 行逐字节相同。此核对仅证明样本，不是 CASE-53 窗口或发布验收。

原版差异不能以性能收益抵销；新旧两种个人路径、真实/离线、权限/功能、安装/调用、受理/完成、任务/通知、历史事实/当前资格分别给证据。未通过项按设计 §12 阻塞对应范围。

---

## 8. 审阅、定位与技能选择回归（v1.4-design.1 · 待执行）

[需求与样本](../.talking-us/20261213-1624-swarmbot-详细需求文档.md) · [设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) · [API-19～25](api.md) · [DB-05～08](database.md)。SWARM-01～06、CASE-01～34 的原版本记录不变；新增 SWARM-07 本机审阅、SWARM-08 跨群定位、SWARM-09 默认资源与可选技能。S-06 仅作历史原件与小库只读走查；新增产品用例均未跑。隔离不等于许可：新建/复制业务样本、造数、故障注入、写文件、装包、外部登录、订阅配额和真实模型逐项待许可。只读静态检查不能标 LIVE-PATH。

| CASE / 追踪 | 正常入口与条件（未来测试位置） | 能区分错误实现的断言 |
|---|---|---|
| CASE-35 · SWARM-07 · REQ-05/08 · AC-17/26 | S-07 真窗右上入口、最小宽、F6/7/8，手动展左栏；无绑定→设置→展开子目录→同名搜索→快速刷新/切群→重开；`tests/ui_contracts.rs`、`group_contracts.rs` | 无绑定可聊天。草稿、锚点、选轮、拓扑双向定位不丢，重复刷新一单。空、无结果、失败分开；软硬链接、同路径新 inode、解绑、未授权和晚返回均不显旧内容，普通编辑不刷新身份。 |
| CASE-36 · SWARM-07 · REQ-08 · AC-17/26 | S-07 点代码/Markdown/Office，退出、选作附件、另行选入授权及手填新文件；`attachment_contracts.rs`、`workspace_contracts.rs` | 浏览零发送零授权。分别验 0/1/32/33、路径 511/512/513 字节、分段 127/128/129、重复/分号/敏感名称、96 KiB ±1 和精确值、凭据、附件 4/5 和 2048 字节前后；合法业务值仍须过 64 KiB 实际帧。禁静默裁切授权。 |
| CASE-37 · SWARM-07 · REQ-03/09 · AC-18 | S-06 双卡、变更页、收据回跳；S-07 加新建空文件、仅换行、重复行、中文长行、二进制、无产物、失权、已清理及损坏；`workspace_contracts.rs`、`ui_contracts.rs` | 两条运行各自第 2 行 +1 −0、其余 38 行对齐，原件不变；逐行/并排/原件切换同一运行。512 KiB、4 MiB 各验 ±1 及端点，超单帧可分块；受限不报 0，不把同散列合并。 |
| CASE-38 · SWARM-07 · REQ-04/09 · AC-19 | S-07 隔离 APFS 多文件普通、比较、冲突和拒绝；只点一文件，申请后退出、重开确认、并发确认、断开再读；`product_contracts.rs`、`workspace_contracts.rs`、`tests/live_cli.py:375–410` | 申请前无预览登记，申请不写工作区，确认列全路径。仅 Skipped/Conflict 当下复核通过才可手动发布；已合并读回、失败门禁不写。旧票、改件、撤权、未决、缺收据、并发替换均不得二次写。对照发布日志、审计、原文件字节、另一个分支及 Markdown。 |
| CASE-39 · SWARM-07 · REQ-09 · AC-20 | S-07 获准仓同一路径有 HEAD、暂存、工作文件及独立提案；另验首次提交前、未跟踪、冲突、越界父仓、缺对象、变动中的 index、过滤器和外置 gitdir；拟 `tests/review_contracts.rs` | 两组分列、各自两侧正确，用户行不算 Bot。无可靠对照不报空；无仓不影响补丁。跟踪文件打开范围、子进程及网络，工作树、索引字节与时间、引用、配置均不改；不读取相邻项目，不发模型。 |
| CASE-40 · SWARM-08 · REQ-03/12 · AC-28/29 | S-10 从甲查乙旧页，长正文超摘要、相同文本不同群轮、最近 20 轮以外、全局 seq 缺口、单个汉字及带点/下划线/% 路径；拟 `tests/history_search.rs` | 一次查全可见未归档群，逐项对照原群/消息/轮和毫秒时间。首片无命中不提前报空，分页无重复或漏边界；列表不切群。一次点击突出原消息、命中处可读、选中原轮，返回原收据与变更。重启仍可查。 |
| CASE-41 · SWARM-08 · REQ-03/12 · AC-28/29 | S-10 出结果后归档、失权、删目标、同 seq 进展变化；换词和点两次乱序、切群、滚动时新消息和本群旧发送回执到达；`ui_contracts.rs`、拟 `history_search.rs` | 过期结果消失，失败不切群不恢复，空词不查；新选择不被覆盖。两群草稿、原幂等键、阅读锚点保留，不误标尾部已读，不发消息、恢复、停轮、写文件。核敏感原文不进诊断。 |
| CASE-42 · SWARM-09 · REQ-01/06/10 · AC-21/22/23 | S-08 真实无浏览器环境与已有个人独立 `ego-lite`/6 处软链环境，离线解压新包、升级、重开、卸载、回退；核查签名包资源与设置页。 | 产物不含 `ego-browser`、`ego-lite` 或 `ponytail` 预装资源；包外既有技能、6 处软链、隔离属性、浏览器及个人资料前后哈希与目标不变；保留原生内置浏览器预览；无自动执行脚本或后台浏览进程。 |
| CASE-43 · SWARM-09 · REQ-03/04/11 · AC-24/25 | S-09 使用分别未装、禁用、已装未选的环境，覆盖编写、只读审查、直派、群主、点名、Peer、比较、备援、替换、重试；再试本人主动选用与取消。 | 其它准入合格时未选也可执行，不隐式安装或调用；主动选用沿用原机制，失败可不选继续。停止、撤权、超预算、未知与兄弟成果保护仍独立生效。 |
| CASE-44 · REQ-01/05/07～12 · AC-15/16/26 | S-07～10 在无额外预装 Skill（无 `ego-browser` / `ponytail`）和无外部浏览器下，默认与最小真窗、亮暗和减少动效；复用 CASE-33 规模须先获准；设计 §8 | 记录逐对冷启、空闲/峰值/收口 footprint、首用、搜索读取量/取消、WAL、刷新与键盘 IME。慢读取时先停正在发布的 A 再停 B，B ≤3 秒给反馈，A 不发新许可；无持续线程/缓存增长，不以状态测试替代。 |
| CASE-45 · REQ-01/06 · AC-01/02/13/14/27 | S-03/05/07 走现有个人工作台、导入、清理、重开、已启用的认证渠道；`personal::tests`、`settings_contracts.rs`、`access::tests`、`v05_contracts.rs` | 个人会话/团队/笔记冲突和 16 MiB 预览边界、定时 0/1/10080/10081 分钟和 12/13 项正确；群搜索不收个人消息。旧库不补造证据，冲突升级回滚，未来版本拒写；未知或可应用工件保留。Web 不得直调新能力；IM 不具可信身份及投递键仍关。 |

所有用例从正常入口操作、刷新/重启读回并对照禁副作用；静态、真实样本只读、定向集成、真机与真实外部调用分栏记录版本、环境、许可范围、原始证据及未测项。定向执行示意：`cargo test --offline --locked --features ui --test ui_contracts desktop_state_in_flight_submits_are_scoped_to_their_group`；新增文件为拟建位置，不是当前可跑命令。命中权限、故障或真实 CLI 前置时先核准，再只运行对应 case。

### §8 补充反例 · design.2（下列均待许可、待执行）

| 复用用例 | 必须能区分的反例与判定 |
|---|---|
| CASE-35/39 · G1 | 绑定到受保护根、上级仓、外置 gitdir/commondir/alternates、链接和被替换的父目录、大小写/规范化别名、索引中已删除的敏感路径、任意 OID 或跨批 entryId：不得读取越界内容或返回受保护名称。以真实文件打开轨迹、进程/网络记录和前后索引/引用/工作文件摘要核对；不能只看界面。 |
| CASE-39 · G2 | 同路径 HEAD=A、stage 0=B、工作树=C 应分别 A→B 与 B→C；等长同 mtime 变更也要发现。核受跟踪且匹配 ignore、否定规则、无首提交、冲突、多级 delta、非法/截断 pack、预算耗尽、刷新中变更。未支持或未查完不得报干净；无 Git 仍能看 S-06。 |
| CASE-40/44 · H1 | 用获准的 CASE-33 规模记录字节分布与计划，在零命中片中间取消、恰好装满结果页、256 行边界、跨洞、单行超软预算处续读；每个 key 和首个字节范围与离线逐条枚举一致。搜尽才报空，切词不让旧查询继续占用工作者。记录设计 §8.1 全链指标，不引用 S-06 微秒数作容量基线。 |
| CASE-41 · H2 | 本群不变、另一群归档或撤权；命中后同 seq 修改，旧定位事务完成到渲染之间发生切群或换词。遮蔽后重新核准，旧回复不换群、不恢复归档，不标最新已读；晚到发送回执不得删新草稿。 |
| CASE-37/38 · C1/C2 | 用 S-06 区分同 SHA 两运行及授权二项只改一项。S-07 另测自动成功但 manifest=unknown、当前门禁依赖变化、同内容换 inode、旧 preview 直调、跨票、取消/过期、双击与同根 Markdown/自动/GC 竞争。已拒绝 n 经本人重审到 n+1，旧 n 回调更新 0 行。核每次审计、目录、索引及原始状态。 |
| CASE-38/45 · C1 | 分别在 starting 后、最终许可后、文件交换中、published 后结算前中断。检查原元组、防自阻塞、撤权先赢零交换、部分回滚未知冻结、许可后缺证不重写、收据相符只补账、重复查无第二次发布。旧 seq=0 不据新默认列判未写；仅有外观相同文件不能补成功。 |
| CASE-43 · K-01～04 | 既有个人安装不被扫描、删除或覆盖；未装、禁用、宿主不支持与重启均不阻断普通任务、开发、审查或发布资格。原安全门禁失败仍应拒绝；不能因选择变化重新发单。 |
| CASE-45 · DB-08 | 隔离路径验证无库及已有 v1～3 至拟 v4（12 表、仅新增三列），继续验证 v5（23 表）。旧草案同号异构、跳号与未来版本拒写；无专属技能列、触发器或证明表。零外键，保护原版和未决证据。 |

**已有证据边界。** 本轮仅核 live-40 清单、S-06、纯读取原语、协议导出、锁定源码及同引擎空库 DDL/计划；资料见设计 §3～6 和 DB-08。未构造业务数据，未执行实装、真实模型、授权变更、发布竞争、窗口性能或完整产品验收。

## 补丁断点与本机工具（0.8 Iced）

1. 只在独立临时实例运行已有 `tests/live_cli.py --case compare` 样本。模型授权、隔离守护进程与引擎适用下节门禁。手动选其中一个 WorkspacePatch，另验 Delivery。分别在文件已同步但发布凭证未写，以及发布已返回但 settle 未执行处终止临时副本；确认数据库只有 starting 和 accepted。正式包不得带注入点。
2. 缺凭证、假 merged 清单、错摘要、错 ID、变更路径换成同样授权的另一文件时，重启和重试均须 unknown，不得有 ok。还原原回执后，只补账一次；修改后的用户文件在重复确认、重启前后核对 SHA-256、inode、mtime、ctime。自动合回不替代本项。定向回归：`cargo test --offline --locked --test workspace_contracts`。
3. 首次启动与侧栏分别检查六个命令 / 七类适配器。版本查询异常不得当作最新。仅在已有工具的独立副本点击升级，核对升级中防重入、版本读回、错误提示及重开结果。定向回归：`cargo test --offline --locked --features ui --bin swarmbot-ui local_tools::probe::tests`；显式运行 `inspect_local_tools -- --ignored --nocapture` 会启动本机版本探测并访问公开版本源，不会自动升级或派发模型。

## 7. 真实执行定向回归

**2026-12-13 复验。** 以测试场景而非命令次数计数。真实订阅、无模型回答的拒绝路径、故障注入和机制单测分开记录。最新实测与环境见 [本轮验收](../.closed-loop/tasks/live-execution/progress.md)。

| 验收点 | 结果与证据 |
|---|---|
| S-01 / S-02 | 解压包在新建隔离 Git 仓库内由群主公开点名三位成员，并行产出 Rust 函数及其单测、Cargo/npm 对比报告和独立审查。宿主核验源码后单独执行中文和空串测试通过。后续只点名 review，仅该成员作答；邮箱和作用域包名不派成员。三轮重启及停机恢复读回相同。 |
| 回答与分支 | compare40 的两个模型在历史、关注消息、近期消息、全文、收据和 Markdown 中按运行匹配。branch40 的两代 MODEL_UNAVAILABLE 均无回答模型；成功兄弟保留。空白字符串另有 Rust 单测。 |
| 桌面与发布 | 真窗预览、首次点击均未写，第二次确认仅应用选中补丁；重开同一数据根，分别查看两条全文并导出 Markdown，821 字节逐字节匹配，补丁应用和导出各一笔。 |
| 并发与隔离 | peer41 七次运行逐级返回；peer-capacity39 容量为 1 时等待不占槽，另一次提交 BUSY；peer-revoke40 撤权后不再派发。write42 在两个签名 Codex 进程上核实 Seatbelt 拒读写工作区和数据库，允许各自临时目录，禁止 fork。 |
| 故障与权限 | fallback-budget39 二代预算拒绝后 partial；stage-early40、stage-late40、stage-crash38 分别验证未投递、受理延迟、缺证锁根和恢复。退避采用 backoff37 的 5010 ms 实测，backoff41 未触发。 |
| 本机门禁 | 定向 Rust 14 组 77 项，另验运行时隔离和停止竞争 2 项；临时签名、格式及 Clippy 通过。独立复核关闭额度、回程来源、分页、替换槽、同成员回调及模型标签问题。非 Codex 六类仅验健康与禁用，未执行。 |

本节针对新增隔离模式；第 6 节的离线候选是历史基线。真实用例入口为 `tests/live_cli.py`，必须指定本机构建的 --binary、签名原生 --codex-bin 和 --case；写入正例还需独立 --engine。用例只在临时目录复制本项目样本，消耗订阅额度，不应纳入默认测试。每个运行结论独立判定；外部过载、断管及未出现预期故障不能充作成功。

| 场景 | 通过依据 |
|---|---|
| 点名、公开计划、双模型并发 | chat32、planned31、multi31：检查成员、计划、分支、汇总与重启快照；cross31 拒绝占用目标上的新比较。 |
| Peer | peer25 跑通 lead → dev → review → audit → review → dev → lead；peer-bound34 限两层、peer-cycle32 防回环，peer-stop31 在 audit 执行时停止。序列化交接上限另有单测。 |
| 写入与门禁 | write34、compare34、apply34 分别检查双成员隔离合入、比较不写回、选定分支确认与幂等；conflict28、gate28、budget28、scope28、forbid28、batch-deny30、unchanged28、no-engine28、permissions28、patch-revoke32 覆盖冲突、拒写、无变更、缺引擎、权限矩阵和预览后撤权。 |
| 恢复与停止 | fallback31、replace31、branch31 保留兄弟并逐槽恢复；stop31、crash31、disconnect31 区分已停止和缺证。stage-early35 / stage-late35 分别在投递前及建槽应答延迟时停止并杀守护进程；stage-stop34 / stage-revoke34 / stage-crash34 覆盖槽已受理的边界。 |
| Iced 真窗 | 独立数据启动、输入、双模型发送和确认写入；在真实传输故障现场仅复跑失败分支，预览和第一次点击不写，确认后只有所选修改；重启该补丁变为只读。另有状态测试覆盖读取模型失败、过期回调及重试沿用原授权。 |

上述编号对应本轮本机运行记录，详见 `.closed-loop/tasks/live-execution/progress.md`。最近 8 次失败中 3 次同指纹熔断由工作区契约验证；本次 Codex 禁工具，没有声称跑过外部命令死循环。

## 6. v0.8.0 离线候选回归

- 入口与历史：ui_contracts、group_contracts、attachment_contracts，覆盖并发发送、同序号卡片变高、跨群旧响应、组字拦截、附件独发、路径/凭据拒绝、同名目录替换与软链重定向。原生文件窗口与拼音候选必须另报实操，不用状态断言替代。
- 执行：plan_contracts、comparison_contracts、recovery_contracts、v05_contracts 覆盖冻结计划、禁用和撤权、比较约束、故障接替、树退出和崩溃断点。product_contracts 实跑私有 UDS、APFS、断线、拥堵与锁库，写入许可前后区分；workspace_contracts 另验既有文件的 clonefile/三路合并、预算、冲突、link 防护。新建 Markdown 没有旧文件可克隆，不等于真实多 CLI 写仓库。
- 配置与个人：admin_contracts、settings_contracts、personal::tests 分别验白名单导入、撤权代次、清理、单聊、团队、定时和 OOXML 文本。access::tests 及 product_contracts 验本机认证网关；node --test tests/webwatch.test.cjs 在 JS 模拟环境验断线 65 条补页及切群，不是外部浏览器实测。
- 第三轮反例：product_contracts 先停发布中的 A 两次，再停排队的 B；在落盘与审计之间拒写，重启按原确认补齐唯一审计。settings_contracts 复核已应用与已替换导出按完整树回收、原用户文件不变、清理后原键仍可查。三个反例修复前失败，修后定向通过。独立审查已到三轮上限，修复后不宣称独立通过。
- 完整核对见 [40 项清单](../.closed-loop/tasks/desktop-product/requirements.json)。性能只报观测值；不以合成容量数据、未授权真实模型或测试入口模拟线上放行。

> 下方为原设计与历史切片。现行范围以本节和最终验收清单为准。

---

## 1. 拟新增功能清单（全部待实施）

| 功能 ID | REQ / AC | 入口、角色及关键契约 |
|---|---|---|
| SWARM-01 | REQ-01 / AC-01, AC-02 | macOS 主窗口/原生 WebUI/原生通道（所有者或其可信委托）；Electron IPC、HTTPS/原生会话，IM PEND-01 暂禁；主机继续执行并可刷新读回。保留原生个人对话、Team、Office 和 Cron，不把 Cron 扩展为群触发器。 |
| SWARM-02 | REQ-02 / AC-03, AC-04 | 一级导航、建群/设置/成员/Bot 管理；1 群主 + 1..20 专职成员不重复，工作区经本机授权，群软删不删文件；七类 CLI 健康检查不伪报。 |
| SWARM-03 | REQ-03 / AC-05, AC-06, AC-07 | 单流群聊、输入法与 @ 联想、文件引用、对比开关和轮次急停；公开计划先落盘，直点不经群主，不误停其他轮次；重连按 revision 快照。 |
| SWARM-04 | REQ-04 / AC-08, AC-09, AC-10 | BotRouter + 独立 zerogrokd、APFS CoW 与串行三路合并、0-Token 门禁和一次合格备援；单槽换代，遥测、失败报告和兄弟成果保留。显式多模型只对用户选中的一名 Bot 展开；可写分支只产独立补丁，其余照常单模型。 |
| SWARM-05 | REQ-05 / AC-11, AC-12 | 抽屉用受限 MessagePort，组内拓扑、键鼠/触屏、亮暗、减动效、双向定位、已清理工件提示；查看/应用补丁走 API-15。 |
| SWARM-06 | REQ-06 / AC-13, AC-14 | 首次引导/设置/诊断；独立数据根，原插件/合规导出文件只读，冲突跳过，可对账，保留范围外只清自身附属文件。 |

## 2. 继承的功能与风险回归

- ZeroGrok 3dd6d4a6 的[上游功能回归](../../ZeroGrok/docs/features-and-regressions.md)：BOT-01/02（健康/开关、坏配置/悬空链接与锁保护）、RUN-01～04（默认 10/6/5，配置上限 50/30/5；Peer 深度 3/5、8 KiB 交接；主模型与最多 4 个附加配置去重；run GC 默认 500 条按整树；最新 8 次失败调用内 ≥3 次同指纹；Codex 交接尾段、plan 终态、跨 Provider 隔离、TaskSlot 与 kqueue）。
- 新作用域不得改变未注入作用域的 Antigravity 路径；只用独立源/目标目录做继承回归，不启动真实原插件或改其开关、锁、历史。保留 AionUi 原生会话、Team、文件/Office、Cron、托盘路由、原生 WebUI 登录与 IM 原生会话；只跑受影响的定向项目。

## 3. 定向验证与回归用例矩阵

> STATIC / MECHANISM 只证明源码或局部机制；LIVE-PATH 走已经实现的真实入口。业务样本、故障注入、批量造数、模型帐号调用、外部 IM 发送和任何真实数据写入均待许可。沿用需求 S-01～S-05 来源；不以模拟结果替代验收。

| CASE | 追踪 | 类型与前置；入口和判别断言 | 证据状态 |
|---|---|---|---|
| CASE-01 | AC-01 / V-01 | LIVE-PATH，macOS arm64/APFS 目标包、独立数据根；冷启动不开 Antigravity，走原生对话、Team、Office 与群入口；验证原生 DB、IPC、内部脚本无重复 GUI、无宿主环境泄露，冷重启读回。 | 底座包已生成；隔离 Electron 冷启动受阻，Swarm 入口仍待实施及许可 |
| CASE-02 | AC-02 / V-03 | LIVE-PATH，实际 HTTPS WebUI：未登录不派发；合法登录、发消息、刷新、跨端读回；首屏加拓扑观察一分钟，区分 401/403/429/503；网关登出关闭既有 SSE、UI 清敏感内容，桌面任务不停止。验证原生登录、刷新、退出及无窗口路径。 | 源码限流已证；实际待验 |
| CASE-03 | AC-02 / PEND-01 / V-04 | 先证实 ACP 可信身份、稳定投递 ID、cancel/idle；可行且获渠道许可时测两条同文各执行一次、同条重投不双发、断链主机照跑且恢复读回，显式取消只停绑定轮次；真实 idle 边界和失败补推分别测。 | 上游已查路径未传必要输入；阻塞 |
| CASE-04 | AC-03 | LIVE-PATH，隔离群：空白群名、缺群主、零成员、重复 ID、非法目录拒绝且保留输入；在途改群仅影响新轮；有未收口轮拒删，按确认删除后视图消失、工作区完好。 | 待 S2 与许可 |
| CASE-05 | AC-04 | REAL-DATA-DRY-RUN，真实 CLI 或已获准缺失环境；健康检查展示路径、可证登录态与能力缺口，无法判断显示未知；不降级、不调用模型。 | 待 S2 |
| CASE-06 | AC-05 | LIVE-PATH，S-01；群主公开落盘拆单及点名名单先于子启动；未公开、未列入或群外不得启动；编程与非编程并行，汇总重访一致，长原始日志按需。 | 规格走读；待 V-02 和许可 |
| CASE-07 | AC-06 | LIVE-PATH，S-02；精确单/多点不经群主；邮箱和作用域包名不误触，同名提示选人；中文 IME 不误发；A 在途时 @ 另起 B，同群但互不误停。 | 待 S3/V-02 和许可 |
| CASE-08 | AC-07 | LIVE-PATH + 待许可故障时序；A 多根与 B 同群，停止 A 后 A 全树收口、B 继续，重复停止不推进代次；停止先赢无后续启动/合并；合并先赢证实完整结果，无法证实待对账；核对进程树、字节和审计。 | 原机制反例已证；新围栏待验 |
| CASE-09 | AC-08 | REAL-DATA-DRY-RUN，已获准独立 APFS 仓；双写过 CoW+串行合并，冲突无半写；无 daemon、非 APFS、能力缺失均禁写，无裸写降级；两群同路径仍严格分组。 | 待 V-02 与许可 |
| CASE-10 | AC-09 | LIVE-PATH + 待许可边界；白名单外真实文件不变；8 次失败中 ≥3 次同签名熔断；依次验单点、多点、未点名：只选中的一个 Bot 对同一任务展开，群主仅统筹一次，其余单模型；两可写模型得两独立补丁且工作区不污染。未点名缺合法计划项时不派任何子任务；未选、越权、选非点名 Bot 或重复模型不展开；失败不能换成另一 Bot 做比较；同 Bot 跨任务异模型冲突、不留孤儿；整轮预算可见。 | PEND-02 已确认；实际轨迹待 V-02 与许可 |
| CASE-11 | AC-10 | 待许可故障注入；合格备援一次，同级/降级且防环，保留兄弟；失败有 FailureReport 与 waiting_user，可手动只恢复单槽或收口 partial；未知不能标 partial。 | 待 S3/S4、V-02 |
| CASE-12 | AC-11, AC-12 | LIVE-PATH，桌面及可用的移动 WebUI：Tab/Enter/Space/Escape、触屏缩放与平移、鼠标锚点 0.35–2.5x、不抢外层滚动、避障、红蓝遥测、减动效/亮暗；4s 内更新不重建浮层；双向定位、切群、GC 后保留摘要。 | 待 S4；WebUI 依赖 V-03 |
| CASE-13 | AC-13 | REAL-DATA-DRY-RUN + 待许可隔离夹具；原目录只读哈希/时间戳比对（除 atime）、重名不覆盖、损坏逐条报、原插件停用不连动，无原目录锁/临时文件；悬空链接、源变化、根目录别名拒绝；可选择合规导出。 | 待样本许可；应用限隔离目标 |
| CASE-14 | AC-14 | LIVE-PATH + 待许可断点；冷重启对账，历史/配置/可恢复槽读回，未知不自动派发；仅清理保留窗外无活跃引用的独立文件，活跃和未知槽及用户文件不动。 | 待 S3/V-02 及许可 |
| CASE-15 | P-02 / DB Q1～Q5 | MECHANISM：用 SQLite 空内存库核对 DDL、表约束、零外键与 Q1a/b/c、Q2、Q3、Q4a/b、Q5 索引计划；无业务样本。后续在获准目标驱动测同计划、10 万消息/5000 轮次代表性容量，不假报时延。 | Python 3.53.3 与打包 Electron SQLite 3.51.3 空库都通过；真实规模待验 |
| CASE-16 | 审计与授权 | 验建群、派单、停止、热替换、导入、导出与被拒场景；requestId 串至终态，无敏感内容；审计异常时不受理新写入，停止/撤销仍可阻断执行。 | 待 S1/S3/S5 与许可 |
| CASE-17 | P1-08 / AC-02/12 | 断线期间只原地改旧 seq 卡片并推进终态；重连读回新 revision、旧卡片与终态，无重派；覆盖订阅夹缝、切群晚到、未读标记。 | 规格走读；待 S3/V-03 |
| CASE-18 | P1-07/10 | 待许可断点：派发前、根 run 未回填、收据丢失重启；只有未跨边界 queued 可自动首发。文件替换之前/之后：旧摘要才可显式重试、新摘要补原批次、未知冻结写；同键异参冲突。 | 规格走读；待 S1/S3/V-02 |
| CASE-19 | P1-04/05 | 目标 Electron/浏览器：父子 frame 不共享能力，切群撤销端口；两群共工作区仍不能跨群读/控节点；外部 CLI 取不到宿主或其它 Provider 凭据；拒绝有审计且无副作用。 | 待 V-01/02/03 |
| CASE-20 | AC-09/11 | 获准独立仓；打开合法工件、确认后受保护合并，竞争/失效/停止拒绝；刷新只见一个结果，同键/同工件不双写，GC 后 410、摘要仍在。 | 待 API-15/V-02 |
| CASE-21 | P-01 / macOS 安装 | 固定锁文件、目标原生 ABI、实际制品和签名；冷启动、退出/重访、Swarm 故障时原生可用；不读插件素材。 | arm64 DMG/ZIP 与包内 SQLite 通过；冷启动受阻，非生产发行包 |
| CASE-22 | P1-06 | 受理后、成员启动前改模型/工作区/群主，旧轮用冻结配置、新轮用新设置；即时撤销只收紧；删除被活跃群或未收口轮次引用的 Bot 拒绝。 | 待 S2/S3/V-02 |
| CASE-23 | P-02 / 安全 | 目标驱动与批准数据量；打满有界操作，查询/审计压力不拖垮正常任务与急停；验组/消息/缓存上限、超时和降级，记队列与锁耗时。 | 待容量许可与目标环境 |

## 4. 探针门禁与证据记录

| 门禁 | 最小动作、失败条件和阻塞面 |
|---|---|
| V-01 P-01 宿主/抽屉 | **部分通过**：固定提交与锁、编译、定向重建后包内原生 SQLite、arm64 DMG/ZIP、AionCore 独立回环健康均已证；受保护环境的完整 Electron 冷启动受阻，正式桌面路径与 Swarm preload、子 frame、CSP/MessagePort、内部脚本未验。详项目注意事项 §4.1。 |
| V-02 执行围栏 | 在隔离 APFS 用无需模型的现有入口/获准夹具验证稳定派发收据、逐轮/槽停止、执行作用域、OS 隔离、合并提交竞争和中断恢复；不证明安全则不接通实际 CLI/补丁应用。 |
| V-03 WebUI | 固定版本、可信 HTTPS、localhost 上游及无窗口启动；实证原生路由安全、认证/限流/登出撤流、断链快照；无法满足则远程关闭。 |
| V-04 IM | 先只读验证 Custom ACP 能传递身份、稳定投递 ID，区分掉线与取消；缺失转 PEND-01。真实通道发送/回调另授权，不阻断其它入口。 |

本轮实跑 CASE-15 空库子项：Python SQLite 3.53.3、显式非空标识、零外键、消息游标范围搜索、活跃轮次部分索引和审计续页二元组搜索。随后在 V-01 用实际 arm64 包装入的 SQLite 3.51.3 再验空库，索引分支一致；未调用模型、访问真实 IM、打开原插件数据或执行生产验收。后续按版本、配置、输入和环境记录证据。

## 5. Iced 群聊执行链定向验收与 V-05 门禁

对应 [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md)、[接口 §7](api.md#7-iced-群聊执行链iced-窗口与私有-uds-离线切片已实现) 和[数据库 §7](database.md#7-iced-执行账本最小-rust-建库与恢复已实现容量与产品迁移待验)。2026-12-12 最小窗口在本机隔离目录 `/private/tmp/swarmbot-ui-verify/` 验证 UI-01～04，修复后在 `/private/tmp/swarm-fix.ZcfWQ6/` 验证 UI-05～06；不把 R-01/R-02、之前的 V-05 沙箱结果或本轮实测扩大成完整 CASE 通过。

| 子项 | 真实入口、判断依据与结果 |
|---|---|
| UI-01 冷启与建群 | 临时签名包冷启只配 3 个离线替身，无库、无 socket、无 daemon；窗口创建“离线”群，UDS 读回 1 群主 + 2 成员。 |
| UI-02 输入与防误发 | 窗口级自动按键经系统简体拼音，组字 `qunzhu` 按 Return 只上屏拼音；清空后选“群主”、Return、选“拓扑”。点击发送前 SQLite 0 消息、0 轮；点击后两行同一条。不是实体键盘测试。 |
| UI-03 按轮停止 | 同群 #1/#3 两个独立替身均 accepted，点消息选 #1，停止回执 stopping；仅 #1 出清为 stopped / tree_exited。关窗后 #3 原进程仍在，通过隔离完成信号后 completed，取消代次 0。另一次观察超过替身 30 秒控制窗口，缺终态回执，保留 waiting_user / OUTCOME_UNKNOWN，未假报成功。 |
| UI-04 读回 | Shutdown 后重开显示只读离线。点连接后重新开窗，两个选中轮的规范化快照与关停前完全相同：revision 8、4 消息、2 派发、2 运行。在线时空闲 3000 ms、活跃 350 ms 刷新；断连后保留历史且不再轮询。 |
| UI-05 跨群发送 | 真窗：暂停本轮隔离 daemon，群 A 提交后群 B 仍可发送；B 提交后切回 A，发送仍禁用。恢复后两群各完成一轮，重启后仍为 2 派发、2 运行。状态测试另验迟到成功、失败只解锁来源群，不覆盖另一群的提示、选中轮或重试键。 |
| UI-06 最新进度 | 状态测试：120 条进度（100～219）只选 120～219；仅 100 为进度时选 100 和 121～219。另验同序号进度原地更新。实际两群分别用 `limit=1` 和 2 条追踪序号比较在线、离线与重启快照，每群三份一致；未在窗口压测 120 条。 |

复验：`cargo test --offline --locked --test ui_contracts --test v05_contracts -- --test-threads=1`（6+7）；`cargo test --offline --locked --release --features ui --bin swarmbot-ui private_drafts`（1）。UI-05～06 见修复目录的 `proof/`、`green.txt`、`check.log` 与 `snap-*.json`；UI-01～04 真窗见原验收目录 `proof/`、`logs/`、`original-*.json`、`offline-*.json`、`restarted-*.json`。下列完整场景仍按各自前置条件验收。

| CASE | 追踪/前置 | 操作和判别断言 |
|---|---|---|
| CASE-24 | AC-01/15/16；同机固定 release、等价内容 | 冷启到验证按键落入编辑框，确认不开 Antigravity、模型/CLI、WebView 或常驻 Node。测简体拼音组字回车不发、长内容滚动追加不抢锚点、消息与节点键盘双向定位。另报首次执行用时、各阶段整组 footprint，不能把启动成本藏到首次任务。 |
| CASE-25 | AC-05；获准群主、成员和合法/非法计划输入 | 发送不点名任务，确认唯一计划消息已提交且先可读，随后只启动该计划成员、提交汇总。空计划/群外/重复/流中伪计划零子执行；合法直答不建成员意图。 |
| CASE-26 | AC-06 / CASE-07；单/多点名、非点名特例 | 精确直点只命中选中成员，群主不发言；邮箱/包名不误判，同名不猜。让一次发送回执丢失，同键只能有一条气泡、一轮和一次执行；异参同键拒绝。 |
| CASE-27 | AC-05/12/14；模拟重放与交错 | 重复、旧会话回放和乱序帧不重发或串轮；最终回执与对应消息一致。无新 seq 仅旧卡变化时仍能快照读出，未证实的序号缺口不伪造结果。 |
| CASE-28 | AC-07；A 群主与两个成员在途、同群 B 独立 | 点 A 的停止，先「正在停止」，查 PID+启动戳确认 A 整树（含忽略 TERM 的孙进程）退出才「已手动停止」；B 同一身份继续完成。重复 Stop 保持 stopId/代次，不再启动或自动回退。 |
| CASE-29 | AC-07 / R-02；相同 ACP 错误的两种来源 | Stop 后 ACP error 只在详情，群流不标失败；无停止证据的独立已知错误确实失败。旧成功/错误帧不可复活、覆盖；可证退出凭证仍能成功收口。 |
| CASE-30 | AC-07/14 / CASE-18；获准崩溃断点 | 分别在受理后、认领后未开门及开门后回执丢失时杀进程重开。只有权威证明确没跨门才首发；有可信启动收据补事实，其余保留未知、不重派。PID 复用不误杀。 |
| CASE-31 | AC-12/14；关窗、重连、切群 | 按原目录重开，看同群/轮、旧卡最新版本、诊断/终态与正确图归属；执行仍活只连原所有者。断线保留已知历史，旧 revision/旧组选中响应不能劫持当前页或触发发送。 |
| CASE-32 | AC-04/06/07 / CASE-16/19/22；权限、独立目录 | 绕过按钮传跨组 ID、伪造权限、路径或命令，拒绝且底层无变更；普通配置只对新轮，撤权须拦未发尝试。验证子进程出网、写工作区、读真实 HOME、访问宿主 socket/DB 均被拒；可查脱敏成功/拒绝审计。 |
| CASE-33 | REQ-07 / CASE-15/23；目标 Rust SQLite、获准容量 | 10 万消息/5000 轮代表规模，复核 Q1/Q2/Q3/Q5 键集与群过滤索引、批量加载、无 N+1。填满普通队列仍优先受理 Stop、保留终态；记锁、SQLite WAL、首屏、首次执行与整组内存，同机对比。 |
| CASE-34 | AC-07/14 / DB-01；存储失败/退出证据丢失 | 点击 Stop 时阻止持久写或出清确认：已证归属可尽力止，不新增执行；未确认不得报受理或已停。恢复查同操作并核对退出收据、审计和 revision；未知禁止删现场/重派。 |

**V-05：原生启动闸门与出清门禁（2026-12-11 按实际 Rust UDS 入口实测重新判定）。**

| 判定分层 | 当前结论 | 实测依据与版本 | 仍未闭合缺口（阻断开放真实 CLI） |
|---|---|---|---|
| **SwarmBot 实际 Rust UDS 执行入口离线机制（子门禁）** | **PASS（6/6 + 边界全绿）** | `swarmbot v0.1.0` release（SHA-256 `06a78a8ee9c31460f3e58ea9d218c0897321fbebf46020327feb2fc423a1114e`，Rust 1.97.1 / `rusqlite 0.35.0` / SQLite `3.49.1`，macOS `27.0.1` arm64/APFS）；在 macOS Seatbelt 断网/禁读真实 HOME/禁写只读工作区沙箱通过全部 6 项 V-05 场景（`queued` 认领前崩溃正对照、`before` 发许可前崩溃、`after` 启动回执后崩溃、`lost-start` 启动回执丢失、`lost-final` 最终回执丢失、`siblings` 同群 A/B 并发只停 A 含 `late-a` 拒许可与 B 原身份完成），外加 30+16 轮 `SubmitTurn`/`StopTurn` 并发竞态零卡死、僵尸进程组组长（含重挂 PID 1 忽略 `SIGTERM` 后代）`StopTurn` 出清、活态实时撤权/部分未知收敛、25×30KB 512 KiB 快照边界、`0700/0600` 权限、跨群 `NOT_FOUND`、重启前撤权阻断、中间软链与保护目录拒绝、真实 CLI 硬性拒绝（`EXECUTION_GUARD_UNAVAILABLE`）及 PID 复用不误杀。证据：`/private/tmp/swarmbot-v05-entry/rt/cases/verified-4/evidence.json`（SHA-256 `6324edafceb539662f134ee50af8f3d0cc748804c354578aa529e5b689513555`，及 `verified-4-extra`、`verified-4-zombie`）、`cargo test --test v05_contracts --offline`（7/7）与 `cargo clippy --offline --all-targets -- -D warnings`（0 告警）。 | — |
| **V-05 完整产品放行门禁（开放真实只读 CLI）** | **NOT RELEASED（未放行，真实 CLI 保持硬性关闭）** | 已从独立临时探针推进至 SwarmBot 实际 Rust UDS 守护进程与 `swarm.db` 账本，部分覆盖 CASE-28/30/32 核心机制。 | 1) 最小窗口已覆盖输入、停止和断线读回；拓扑联动、长历史滚动、完整多成员计划与端到端性能仍待验（CASE-24～31）；2) 真实只读 ACP stdio 适配器与群主公开计划 JSON 编排（CASE-25/27/29）；3) 逃离进程组（`setsid`）后代治理与真实 CLI 工作区 OS 围栏（CASE-32 真实 CLI 隔离面）；4) 真实 SQLite 写故障注入下的停止降级实测（CASE-34）；5) 10 万消息/5000 轮负载实测（CASE-33）及电源级断电耐久。本门禁仍不代替 V-02 的 CoW、写回、slot 与热换验证。 |
