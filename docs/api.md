# SwarmBot 接口与桥接契约

## 版本迭代记录

| 文档版本/任务标识 | 北京时间 | 新增/修改/废止摘要 | 影响的接口/章节 | 原因及需求/决定来源 | 适用代码版本/快照与环境 | 验证证据或未验缺口 |
|---|---|---|---|---|---|---|
| v0.1-design | 2026-12-11 11:17 +08:00 | 首次建立待实施接口与桥接契约基线：定义桌面端、远程 WebUI 与 IM ACP 桥接三端认证边界、13 个本地 HTTP/SSE/IPC 接口（`API-01`～`API-13`）、IM ACP 桥接契约（`API-14`）及 `ZeroGrok` 共享核心向后兼容扩展 | 全文（1～5 节） | 需求 [20261211-1029-swarmbot-详细需求文档.md](../.talking-us/20261211-1029-swarmbot-详细需求文档.md) (`v1.0`) 与设计 [20261211-1117-swarmbot-开发设计文档.md](../.talking-us/20261211-1117-swarmbot-开发设计文档.md) (`v1.0-draft`) | `ZeroGrok` v0.1.6；`AionUi` `e108b6b5`；`AionCore` `503a8719`；macOS | **现状为待实施契约**：全部接口尚未编码实现，已基于 `AionUi` `static-server.ts` 与 `AionCore` `aionui-auth` 一手源码核准认证机制 |
| v0.2-design | 2026-12-11 11:30 +08:00 | 按独立设计评审补齐：`API-09` 桌面 `Blob URL + MessagePort` 同源隔离与 `OPTIONS` 预检/Origin 白名单；WebUI 反代注入可信 `X-Forwarded-Host` 与取消 15s JWT 缓存即时联动 `/logout`；允许 `IM Bridge` 访问只读 `API-02` `GET /groups` 并补齐 `imBoundChannel` 与 `bridge-runtime.json` 发现；补全 `API-08` 对热替换/取消/配置的轮次状态守卫及 `API-12` 复合游标 | §2～§5 | 独立设计评审意见 #1～#5, #7 及设计 `v1.0` | 同上 | 全部待实施与 `CASE-01`～`CASE-16` 验收 |
| v0.3-design | 2026-12-11 11:48 +08:00 | 桌面 IPC、WebUI 限流/撤权、IM 门禁；明确轮次、工具作用域、授权引用、快照续传和导入；补齐 API-15～18 | §1–§6，API-01～18 | [需求 v1.0](../.talking-us/20261211-1029-swarmbot-详细需求文档.md)、[设计 v1.1](../.talking-us/20261211-1148-swarmbot-开发设计文档.md)；审核 P1-01～10 | AionUi `e108b6b5`、AionCore `503a8719`、ZeroGrok `3dd6d4a6` | 上游关键入口源码已核对；SwarmBot 契约全部待实施，远程与引擎能力另设门禁 |
| v0.4-design | 2026-12-11 12:15 +08:00 | PEND-02 已确认：复杂轮次只展开用户明选的一名 Bot；明确选人、计划及恢复保护 | API-05、API-08、§3.1、§6 | 用户本轮确认、设计 v1.1 §4.4 | 目标契约，尚未编码 | 静态对账；实际比较与写保护待 V-02 / CASE-10 |
| v0.5-design | 2026-12-11 14:31 +08:00 | 补 Iced 本机命令、计划及停止收据；旧远程与宿主未实施 | §7；API-04/05/06/07/17/18 | [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md) | Iced 0.14/R-01，ZeroGrok 3dd6d4a6/R-02 | 新原生调用、进程清理收据待 V-05 |
| v0.6-v05-impl | 2026-12-11 16:08 +08:00 | 落地私有 UDS `v=1` 最小 Rust 执行入口（`CreateGroup`/`SubmitTurn`/`StopTurn`/`ReadSnapshot`/`Shutdown`），明确已实现离线切片与仍待实施接口边界 | §7、§7.1、§7.2 | 用户授权在 SwarmBot 实现最小 Rust 启动许可/按轮停止/回执读回并接入 V-05 六项场景 | 本地未提交 `swarmbot v0.1.0`（Rust 1.97.1、release SHA-256 `06a78a8e...1114e`、macOS 27.0.1 arm64） | `v05_contracts` 7/7、`verified-4` 沙箱全绿（含 30+16 轮竞态、25×30KB 512 KiB 快照与僵尸组停止）；`API-04`/`07`/`18`、ACP/计划 JSON、Iced UI 及真实 CLI 仍待实施与门禁放行 |
| v0.7-iced-ui-slice | 2026-12-12 18:18 +08:00 | 增加 ListGroups 与桌面调用约束 | §7 / 7.1 | 用户要求最小 Iced 群聊接入离线 UDS | 本机未提交，macOS 27.0.1 arm64、Rust 1.97.1、Iced 0.14.0 | 真实 UDS 与 SQLite 读回相同；无真实 CLI |
| v0.7.1-group-submit-watch | 2026-12-12 18:33 +08:00 | 明确按群发送和进度卡追踪顺序 | §7.1 | 继续修复跨群发送与长会话进度追踪 | 本机未提交，macOS arm64、Iced 0.14.0 | 私有协议未变；双群窗口及快照读回通过 |
| v0.8.0-desktop-offline | 2026-12-12 20:04 +08:00 | 记录现行离线交付及受限项 | 8. 节 | 完整需求 1238、Iced 1431 | Apple Silicon / APFS | 见 desktop-product 验收清单 |
| live-execution | 2026-12-12 22:46 +08:00 | 本机订阅执行与工作区授权 | 9. 节 | 用户本轮授权、1238 / 1431 | 0.8.0 本地增量，macOS / APFS | 见 live-execution 验收记录 |
| live-40 | 2026-12-13 08:41 +08:00 | 消息与收据的实际模型、对比选择与恢复 | §9 | 本轮授权、AC-04～10 | 0.8.0 / Apple Silicon / APFS | reg40、iso40、labelReview40；见 live-execution 记录 |
| v1.2-design.1 | 2026-12-13 10:53 +08:00 | 本机只读契约、整份确认与技能准入（待实施） | §10 · API-19～25 | [需求 v1.2 · 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[本版设计](../.talking-us/20261213-1053-swarmbot-开发设计文档.md) | 0.8.0 / live-40 · macOS arm64 | 静态核对，未实施 |
| v1.2-design.2 | 2026-12-13 11:18 +08:00 | 限定 Git 数据流、搜索续读和一次性确认；区分协议能力、执行和证明 | §10 · API-19～25 | [需求 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[独立评审修订](../.talking-us/20261213-1118-swarmbot-开发设计文档.md) | live-40 / macOS 27.0.1 arm64 | 本机协议与数据路径核对；未实装 |
| v1.3-design.1 | 2026-12-13 14:10 +08:00 | 新增 API-26～31，重定 API-01～25 的入口、传输与范围 | §11 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md) D-13～15 · [完整开发设计](../.talking-us/20261213-1410-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / SwarmBot 0.8.0 + live-40 源码，macOS arm64 | 注册及调用点静态核对；无运行验收 |
| v1.3-design.2 | 2026-12-13 14:42 +08:00 | 分开直派与会话、明确交接和父退出、工具输出、事件与作用域 | §11 · API-26～31 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[独立复审修订](../.talking-us/20261213-1442-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / S 05ba3ff6，macOS | 按原版注册与执行源码校正，协议未实施 |
| v1.3-design.3 | 2026-12-13 14:58 +08:00 | 补直派授权、独立 Web 和热更新资源协议 | §11 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[复核 §13.1](../.talking-us/20261213-1458-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 独立回执逐项对源，未实施 |
| v1.4-design.1 | 2026-12-13 16:24 +08:00 | API-24 仅核默认浏览技能；撤销 API-25 与关联握手 | D-16 · REQ-10/11 | [需求 v1.4](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 用户确认，文档修订，产品未实施 |
| v1.5-design.1 | 2026-12-14 09:31 +08:00 | 随 D-17 撤销 API-24，不再预装或检查默认 `ego-browser` Skill 与 `ego-lite` | D-17 · REQ-10/11 | [需求 v1.5](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | 同上 | 用户确认，进入第 1 期实施 |
| Fusion-Unified | 2026-12-13 20:40 +08:00 | 主界面和协作入口 | §12 | 用户纠正原生功能归属 | macOS arm64 · 6744099b 增量 | 37 项测试、解压真窗；非全量验收 |
| mira-sessions-bots-20261229 | 2026-12-29 14:11 +08:00 | 工作区只读接口、模型接入和内联命令 | §13 | 会话、Bot 与终端补图确认 | macOS arm64 · [源码快照](../.closed-loop/tasks/mira-sessions-bots-20261229/source-ready.sha256) | [逐项实测](../.closed-loop/tasks/mira-sessions-bots-20261229/test-report.md) · 无已配置供应商，未实发直连请求 |
| mira-trace-20261229 | 2026-12-29 15:20 +08:00 | 工作台单轮执行事件 | §14 | 三张会话截图与确认稿 | 本地 macOS arm64 | [定向验收](../.closed-loop/tasks/mira-trace-20261229/test-report.md) |
| dsh-native-20261229 | 2026-12-29 16:02 +08:00 | DSH 本机凭据 | §15 | 继续修复确认 | 本机 macOS arm64 | [实测](../.closed-loop/tasks/dsh-native-20261229/test-report.md) |
| group-chat-v3-phase3 | 2026-12-30 12:41 +08:00 | 群聊派发与消息读回 | §16 | 已确认的群聊 v3 Phase 3 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase3/test-cases-report.md) |
| group-chat-v3-phase4 | 2026-12-30 13:39 +08:00 | 桌面群聊分页、附件与点名 | §17 | 已确认的群聊 v3 Phase 4 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase4/test-cases-report.md) |
| group-chat-v4-phase1 | 2026-12-30 14:54 +08:00 | 工作台原生线程和分项用量 | §18 | 已确认的 v4 Phase 1 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase1/test-cases-report.md) |
| group-chat-v4-phase2 | 2026-12-30 15:40 +08:00 | 工作台按需上下文与用量观测 | §19 | 已确认的 v4 Phase 2 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase2/test-cases-report.md) |
| group-chat-v4-phase3 | 2026-12-30 16:22 +08:00 | 群聊独立分工与任务依赖 | §20 | 已确认的 v4 Phase 3 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase3/test-cases-report.md) |
| group-chat-v4-phase4 | 2026-12-30 17:12 +08:00 | 执行分级、问候与受控修改 | §21 | 已确认的 v4 Phase 4 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase4/test-cases-report.md) |
| group-chat-v4-phase5 | 2026-12-30 18:18 +08:00 | 群聊宿主验证与收据 | §22 | v4 Phase 5 和 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase5/test-cases-report.md) |
| group-chat-v5-phase1 | 2026-12-30 19:45 +08:00 | 执行观测、逐次响应与工具指纹 | §23 | 已确认的 v5 Phase 1 与 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase1/test-cases-report.md) |
| group-chat-v5-phase2 | 2026-12-31 10:25 +08:00 | 宿主前置验收冻结与隔离行为验证 | §24 | 已确认的 v5 Phase 2 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase2/test-cases-report.md) |
| group-chat-v5-phase3 | 2026-12-31 11:00 +08:00 | 未知目标摘要的轻量结构化开放编码 | §25 | 已确认的 v5 Phase 3 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase3/test-cases-report.md) |
| group-chat-v5-phase4 | 2026-12-31 12:10 +08:00 | 共享只读工具缓存、轻量附件问答与轻量独立审查 | §26 | 已确认的 v5 Phase 4 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase4/test-cases-report.md) |
| group-chat-v5-phase5 | 2026-12-31 14:40 +08:00 | 动态预算调度、暂存层 fail-closed 与十倍目标真模型对照 | §27 | 已确认的 v5 Phase 5 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase5/test-cases-report.md) |

## 27 动态预算调度、暂存层 fail-closed 与十倍目标验收 · 2026-12-31

在 `executionV5=true`、`dispatchV4=true`、`executionV4=true` 与 `groupEngineV2=true` 下（默认关闭，不新增对外 UDS 接口，不改 SQLite Schema 或前端 `types.ts`，`GroupMessage.tsx` 沿用既有视图）：

- **动态预算调度（`src/workbench/run/budget.rs`）**：对齐 `L0–L4` 设计预算（`L0=0`、`L1=450`、`L2=1,050`、`L4` 双写=`2,000`、`L4` 独审=`1,500`）与恢复 vs 冷启成本预测（`native.rs` 统一委托 `estimate_native_vs_resume_cost`，继续禁止恢复过期/临时 CoW 写入目录）。`router.rs` 新增 `deterministic_v5_confident` 对附件只读问答、含只读审查成员的审查请求及单可写成员文件范围请求跳过可选付费 Tier-1 分类器，且 `tier2_score_route` 同分优先 `lightweightV4`。`dispatch.rs` 按 `(fanout, -pred_cost, warm, ms, -tokens)` 排序就绪任务，保留 `max_stalls=2` 与结果未知先对账；当 `max_total_tokens` 已被前序任务耗尽（`used > 0 && used >= limit`）或存在 `partial`/缺用量已结束行时前置阻断后续任务派发（保留 `used == 0` 且无异常行时的首呼回执门禁语义）。`run.rs` 在 `needRead` 与 `repair` 二次调用前实时重查 `ledger::check_turn_usage` 并经 `can_afford_second_light_call` 核验余量，禁盲目升级完整 CLI；`activity.rs` 仅白名单投影 8 项纯数值/固定枚举 `budgetV5`（零路径或提示词泄露）。
- **无硬编码通用证据窗口**：① 非全局总结类附件按双语概念高置信命中提取高分段落窗口+首行标题（问答 `1,500 B`、审查 `900 B`，超长单行按命中词 UTF-8 边界居中裁剪严格 `≤cap`）；全局总结问句与弱命中 `≤8 KiB` 自动回落全文保留，`>8 KiB` 零命中 `0-Token` 回退原生 CLI，有命中置 `clipped=true` 且绝不入 `acked_evidence`。② `ExactSha` 在 `executionV5=true` 下优先选 IDF 唯一（`count==1`）行对齐锚点窗口（`~1,100 B`，非唯一回落 `4,096 B`；`executionV5=false` 保持原 `4,096 B`）。③ `assemble_review_bundle` 与 `needRead` 采用 Diff/符号引导代码窗口（`keep_header → diff_lines → 整词加权 symbol_lines → skeleton` 分层填充，`≤2,000 B` / 补读 `≤8 KiB`），维持 `collect_call_references` 经 `EvidenceCache` 共享缓存。
- **暂存层读取 fail-closed**：`run.rs` `needRead` 补读移除 `ov.read_paths().ok()` 静默回落，先校路径合法性与 `policy.path_forbidden`，再逐路径调 `ov.read_paths(std::slice::from_ref(rel))`：`WORKSPACE_STOPPED` 留存 `evidenceV5` 后立即中止（零二次调用、零回落基础目录），`UNSAFE_PATH`/`DENIED` 等计入 `cross_permission_denied` 并写入 `missing_notes` fail-closed；`execution.rs` `select_light_review` 中 `ov.net_changed_paths()?` 同步收紧为报错即中止。

## 26 共享只读工具缓存、轻量附件问答与轻量独立审查 · 2026-12-31

在 `executionV5=true`、`dispatchV4=true`、`executionV4=true` 与 `groupEngineV2=true` 下（默认关闭，不新增对外 UDS 接口或改前端 `types.ts`），新增三项能力：

- **7 维共享只读证据缓存（`evidence.rs`）**：绑定工作区身份、群组/会话可见范围、权限代次（`binding_epoch` + 角色范围 + 禁改模式）、快照版本（`base` / `overlay:...`）、规范化工具及参数、内容摘要（文件 `FileStamp` 读后复核或群消息 BLAKE3 内容/状态哈希）与工具实现版本；权限检查先于缓存查询，支持有界 LRU（256 项 / 8 MiB）与 Singleflight 并发单飞（取消退出、Leader 失败/panic 唤醒不缓存错误）。接入 `peer.rs`（`group_context_search`/`group_context_read`/`group_attachment_read`，补 `group_owns_attachment` 与真实 `seal_sha`）、`context.rs` 与轻量路径；遥测仅投影 6 项非负整数计数器 `evidenceV5`（零路径/正文泄露）。
- **轻量附件问答**：未点名、无截断且具唯一高置信度事实行依据的查询在 `GroupTurn::begin` 提交后的 `Turn::route` 阶段走 `L0` / `host`（`action="read"`，0 Token，标注 `T<n> "<文件名>" 第 <行> 行` 出处）；点名、多事实（含中英文多问/解释词守卫）或需解释的只读附件问答（`≤8 KiB` 保留带行号全文，大附件双语概念词与事实密度打分、无命中 0-Token 回退原生 CLI）走成员 Pi 轻量无工具通道（`lightRequest: "answer"`、`maxTokens: 2048`、`L1` / `light`）。
- **轻量独立审查与按成本原生恢复**：仅限具备工作区只读权限（`plan`/`ask`/`agent`/`full`，`chat` 绝不越权读源码）且非执行者自审的成员，复用 `lightRequest: "review"`（`maxTokens: 4096`，`completePiLight` 对完整用量且 `stopReason==='length'` 返确定性 `outcomeUnknown=false` 失败留账）。宿主批量打包原始验收要求、Diff、前后真实代码、调用/测试引用（APFS 目录 inode 去重）、宿主验证收据（仅供参考）与关联附件；支持至多 1 次 `{"needRead":[...]}` 受控补读（复用 `read_overlay_or_cached_file` 处理暂存层删除/禁读/凭据，封顶 2 次无 CLI 升级，双次置 `ok=false`/`partial=true`）。原生 `Checkpoint` 向后兼容增加 `acked_evidence`（仅对未截断且实际入栈证据确认），派发前比较恢复预计输入 vs 冷启投影，高成本旧线程自动换新，关闭 `executionV5` 无损恢复 v4/v3/旧广播。

## 25 未知目标摘要的轻量结构化开放编码 · 2026-12-31

在 `executionV5=true`、`dispatchV4=true`、`executionV4=true` 与 `groupEngineV2=true` 下，对开启 `lightweightV4` 与 `controlledEditsV4` 的可写 Pi 成员，开放无需预设最终文件 `FileSha256` 的单文件结构化编码路径（复用既有 `lightRequest: "proposal"` → `completePiLight`，零 CLI 进程、零工具 Schema、零 MCP、零会话、零命令执行权，沿用 `executionLevel="L2"`、`executionStrategy="controlled"`）。不新增对外接口或字段，前端 `types.ts` 保持不变。

准入要求单文件（`≤64 KiB`）、无附件、无凭据、自动发布且具备客观独立验收依据（目标文件 `symbol_rules` 非空，或启用非 `interface-check` 的编译器/测试门禁）；条件不足、目标容器缺失或无结构锚点时在调用轻量模型前 **0 Token 安全回退**既有 L3 原生 CLI。显式携带 `FileSha256` 时继续走 v4 `ExactSha` 字面替换；关闭 `executionV5` 时无损恢复 v4（无 SHA 开放任务回退原生 CLI），保留 v3 与 `groupEngineV2=false` 旧广播兼容。

宿主以 0 Token 生成 1:1 字节掩码（保留 UTF-8 与行号偏移，覆盖多语言注释、原始串、模板串、Swift 字符串插值与 Rust 生命周期），向模型提供导入头、所属容器、声明锚点（`A1..An`，`insert_before` 保护紧邻前置文档注释）与局部片段；模型仅返回严格 JSON（`operation`: `insert_before`/`insert_after`/`replace_range`/`replace_symbol`，`anchorId`，可选 `endAnchorId`，`content`，`reason`，仅剥离单个外围 `json` 围栏）。宿主校验并预检候选（单写手成功结果写入当轮 `preverified` 缓存以避免轮末重复 `swift-test`）；可修缺陷（格式/锚点、`P0`/`P2` 签名、编译错误或断言失败）在未取消、非未知终态且预算未超限下至多发起 **1 次**脱敏最小错误反馈修复，仍失败或遇非可修错误（0 用例、`XCTSkip`/`skipped/todo`、`P1` 篡改、凭据、超时/取消、`GATE_UNPROVEN`、`UNSAFE_PATH`）立即 `GATE_FAILED` 阻断合回且禁止盲目升级完整 CLI。

## 24 宿主前置验收冻结与隔离行为验证 · 2026-12-31

在 `executionV5=true` 下，宿主于启动成员前基于本地确定性规则、冻结授权文件基线与项目既有测试契约自动提取并冻结 `acceptance` 验收规格（不为单轮任务额外发起付费规划模型请求）。关闭 `executionV5` 时不提取 `acceptance`，亦不开放扩展验证器，无损恢复 v4 并保留 v3 与 `groupEngineV2=false` 旧广播语义。

受控验证门禁（`WorkbenchSend.workspacePolicy.objective_gates` 的 `CommandExit` 或 `taskPlan[].verify`）在保留既有 `swift-parse`、`swift-parse-library` 基础上，于 `executionV5=true` 时扩展闭合验证器目录（非零 `expected`、未知命令、旗标或路径逃逸参数及开关关闭时一律以 `GATE_UNPROVEN` 拒绝，严禁执行模型返回的任意 Shell 命令）：

- `interface-check`：校验 `P0` 非空有效授权修改与零越权、`P1` 构建清单及既有测试基线完整性，以及 `P2` 剥离注释、块注释、单双引号、模板串、多行原始串与字符字面量后的授权文件声明及签名。
- `swift-test` / `swift-test:<filter>`（`<filter>` 限 `^[A-Za-z][A-Za-z0-9_./|]{0,127}$` 且禁 `..`、空分支 `||` 与尾随分隔符）：在宿主新建的 `0700` 私有 APFS 克隆中叠加暂存授权变更，对具备明确签名、UUID 与 URL 前缀规则的未知目标 SHA 任务自动注入隔离临时 `P3` 边界测试套件（绝不写回用户工作区），以 `env_clear()` 清洁环境与 `process_group(0)` 执行 Xcode `swift test`，0 用例匹配、存在 `XCTSkip`、编译错误或断言失败均判 `GATE_FAILED`。
- `rust-check`、`rust-test` / `rust-test:<filter>`、`ts-check`、`vitest` / `vitest:<rel.test.ts(x)>`：均在私有 `0700` APFS 克隆与受核工具链身份（校验属主 UID、非群/全局可写及本地脚本位于工作区规范路径内）下执行，拦截 0 通过用例与 `skipped`/`todo` 弱化契约。

`ReadHistory` 的 `宿主验证` 消息在 `verification` 对象中扩展可选字段 `executedTests`、`boundaryDigest` 与 `acceptance`（`P0`–`P3` 条目 ID、优先级、检查说明与布尔 `passed`）。桌面群聊 `SessionPane.tsx` 对携带 `verification` 的通过（`role="system"`）与未通过（`role="error"`）宿主验证消息统一挂载 `GroupMessage.tsx` 渲染验收清单、实跑用例数与收据复用提示，不误归入模型调用异常卡片。

## 23 执行观测、逐次响应与工具指纹 · 2026-12-30

工作台通过 `WorkbenchUpdateSettings` 新增可选布尔 `executionV5`（默认 `false`，非布尔类型拒绝），由返回值与 `WorkbenchSnapshot.data.settings.executionV5` 严格按布尔读回。关闭后恢复 v4 行为，不影响 v3、`groupEngineV2=false` 旧广播、任务分工或既有已完成任务复用。

开启 `executionV5` 后，宿主为本轮启动的 Worker 注入短期轮次作用域 HMAC 密钥（不透传给下游 CLI 子进程），在运行结束事件 `finished.payload.telemetry.traceV5`（及一级意图路由回执 `routingTraceV5`）中记录有界诊断明细，不混入 `ReadHistory` 普通群消息正文或下一轮提示词：

- **粒度与分项计量**：Pi 原生 CLI、Pi 轻量与桌面直连按 `granularity="response"` 记录逐次响应时间点、失败标记与 `usage`（输入含读写缓存，输出含推理）；OpenCode 按 `"step"`，Codex 等累计快照引擎按 `"aggregate"`（不伪造单次响应数组）。任一响应失败、流截断、进程未出清、终态未知或分项求和与运行汇总不一致时强制 `partial=true`，不以 0 填补缺失用量，也不改变原有 Token 预算与扣费依据。
- **工具指纹与重复信号**：每次逻辑工具调用记录响应序号 `after`、类别 `kind`、起止毫秒、32 位十六进制参数指纹 `request` 与文本返回指纹 `result`，以及模型消息实际入栈的 `resultSource`、`textBytes`、`repeatedTextBytes`；宿主同时记录 `hostPromptBytes`、`adapterPromptBytes`、`promptRepeatBytes` 与 `repeatedQueryPrefixBytes`。不导出原始参数、文件路径、文件内容、凭据或原生线程 ID。
- **读取范围与帧上限**：群聊经 `RunEvents`、单人经 `DirectSnapshot`、运行检索经 `GetBotRuns` 读取 `finished` 事件；`GetBotRuns` 校验非空字符串筛选参数，并在事件查询同步执行 `botId`、`projectId`、`rootRunId`（含 `conv:` 会话前缀）范围过滤。路由 64 KiB、常规管道 `8 MiB - 256 KiB` 与事件页 256 KiB 超限时仅降级诊断字段，不挤占合法业务回包。

## 22 群聊宿主验证与收据 · 2026-12-30

工作台沿用 §21 的三个群聊开关。选中本轮 Swift 文件后，单独发送「验证授权文件」可在本机做一次批量语法检查，不调用模型。直接点名、附件、比较或额外任务不会触发此快捷入口。也可在普通工程消息的 `WorkbenchSend.workspacePolicy.objective_gates` 内加入下列门禁，配合 `workspacePaths` 使用。

```json
{"CommandExit":{"gate_id":"swift-parse","expected":0}}
```

`taskPlan` 数组中的成员任务可加 `"verify":"swift-parse"`。结构化请求和群消息的完整任务计划代码块共用解析器。每项验证覆盖整轮所选文件，重复项只执行一次。明确的单任务独立评审要求成员实跑和整轮重新验证，前驱的已核准写入结果仍可按条件复用。另一个模式 `swift-parse-library` 按库解析，拒绝可执行脚本的顶层语句。同轮混用两种模式、无授权路径、非 Swift 文件、非零预期码、仅补丁、未开启执行分级或未知命令均拒绝。模型回传文字不能授权运行命令。

`ReadHistory` 的工作台群消息中，宿主单独记录检查方法和结论。验证消息包含 `action=verify` 和 `verification`，后者记录 `command`、`args`、`environment`、`version`、`inputs`、`exitCode`、`status`、`diagnostic`、`key`、`durationMs` 与 `reusedFrom`。复用时退出码来自原轮，耗时为本次查证耗时。成员操作区分 `modify`、`review`、`read`、`greeting`、`failed`，交付物复用使用 `action=reuse` 和 `routeMode=reused`，结果待核时使用 `action=unknown`。验证成功只表示指定检查通过，写回结果须另核成员合入状态及整轮终态。

## 21 执行分级、问候与受控修改 · 2026-12-30

桌面工作台通过 `WorkbenchUpdateSettings` 设置 `dispatchV4=true` 和 `executionV4=true`，群派发还要求 `groupEngineV2=true`。新开关默认关闭。设置和 `WorkbenchSnapshot.data.settings` 可读回，关闭 `dispatchV4` 同时关闭执行分级。`greetingStrategy` 支持 `light`（默认）、`native` 或 `preset`。使用已有配置接口，不增加单独设置页。

- `light` 由每位成员独立回答。已有桌面直连 Bot 用原供应商和模型。Pi 成员在创建或更新 Bot 时显式开启 `lightweightV4`，要求使用明确的 `provider/model`，通过已安装的 Pi 模型运行库调用原模型，不接受自定义命令、参数或 ACP。没有轻量授权的成员继续使用原生路径。不会在调用结果未知时改用其他模型。
- `native` 保留成员原有引擎与模型。问候与编码上下文分离，不挂载群工程工具或创建 CoW 沙箱。8 名可用成员中前 4 名回答，另外 4 名待命，可用原有点名补充入口。
- `preset` 需要发言成员预先设置 `presetGreeting`，限 1 至 160 个字符，缺项拒绝。回复明确标记「预设问候」，没有模型请求。
- 独立发送「群聊状态」「查看上轮结果」「列出授权文件」或「查看授权文件摘要」由宿主处理。文件查询仅限当前显式选择的授权路径。带附件、点名、比较或附加工程指令时不按单纯宿主查询处理。

受控修改要求 Pi 可写成员另外开启 `controlledEditsV4`，选择单个已存在的授权文本文件，并提供明确目标 SHA-256。可以通过 `WorkbenchSend.workspacePolicy.objective_gates` 设置 `FileSha256`，也可在 §20 的任务计划中为写任务指定 `targetSha256`。完整代码块和结构化请求复用同一套校验，不得重复设置摘要。摘要和目标必须来自用户授权的请求，模型不能自行指定验收条件。chat、plan 和直连只读成员都不能取得写权限。非此类任务保留原有 CLI 或分支调度入口。

成员的 `executionLevel` 区分 L0 宿主、L1 轻量问答、L2 会话复用或受控局部修改、L3 完整原生调用、L4 多人协作或独立审查。`executionStrategy` 记录实际路径。轻量 Pi 成功回执另含 `sdkSetupMs`、`providerCallMs`，分别计本机运行库准备、模型调用往返。用量读取规则见 §18。

## 20 群聊独立分工与任务依赖 · 2026-12-30

在工作台通过 `WorkbenchUpdateSettings` 设置布尔 `dispatchV4`，默认为 false。它与 `contextV4`、`nativeSessionV4` 独立，仅在 `groupEngineV2=true` 时启用新的群任务调度。通过 `WorkbenchSnapshot.data.settings.dispatchV4` 读取设置。问候、显式多模型比较走专用路径。旧广播用 `groupEngineV2=false`，回到 v3 派发用 `dispatchV4=false`。

普通群消息继续使用点名、职责与明确的文件分工。需要准确表达分支依赖时，可在 `WorkbenchSend` 传 `taskPlan` 数组，也可将以下整个代码块作为一条群消息。两种入口只选一种。桌面沿用已有群输入框和授权文件选择，不增加开关控件。

```taskPlan
[
  {"id":"api","botId":"backend","goal":"修改接口实现","writePaths":["src/api.rs"]},
  {"id":"page","botId":"frontend","goal":"实现页面组件","writePaths":["src/ui.ts"]},
  {"id":"check","botId":"qa","goal":"独立只读核验接口","writePaths":[],"dependsOn":["api"]}
]
```

使用群内已启用成员的 ID。每轮 1 至 32 个任务，任务 ID 唯一，目标必填。每项 `writePaths` 必填，空数组只读。路径须是本项目规范相对路径、满足工作区策略并属于发送时的授权范围（如有）。`dependsOn` 引用本轮其他任务 ID。拒绝循环、未知依赖、无序重叠写入和把仅补丁任务当作已发布的上游。保留 `intentId` 以核对请求重放。未知结果先查历史，不自动重发。完成复用时，系统消息说明已核验并跳过模型调用。

`WorkbenchUpdateSettings` 还接受 `maxConcurrentPerAccount`（1 至 50，默认 50）和 `maxAccountTokens`（非负安全整数，默认 0，关闭额外 Token 限额）。后者按本轮已报告用量和同池在途成员限额预留，要求可核实的成员 `maxTotalTokens`。开启约束时使用本地路由。没有可信账户区分的本机 CLI 共用预算，直连按 providerId 分池。这是宿主准入检查，供应商可能在回执前产生费用。

## 19 工作台按需上下文与用量观测 · 2026-12-30

`WorkbenchUpdateSettings` 新增可选布尔 `contextV4`，经 `settings` 和 `WorkbenchSnapshot.data.settings` 读回。未显式设置时跟随 `nativeSessionV4`，新安装两者默认关闭。设为 true 可单独启用群聊与单 Bot 按需组装，设为 false 回到 v3 提示词。原生续聊仍由 `nativeSessionV4` 和成员条件控制，`groupEngineV2` 继续单独控制派发。全面回退时将两个 v4 开关都设为 false。

本轮消息和冻结的可访问范围完整传递。保留生效指令和历史顺序，可按「第 N 轮」的紧凑形式（如「第2轮」）、文件名或资产 ID 查证。无工具成员按相关度内联，附件证据合计至多 32 KiB。片段、缺失或已回收的来源会标明补取方式。具备群检索能力的成员可读取相应只读资源。附件提交上限仍为 32 个，每个 16 MiB。

`telemetry.context` 与 `activity.context` 可选。宿主组装字节为 `projectionBytes`，支持采集时 CLI 用户消息的 UTF-8 字节为 `promptBytes`。另报 `turns`、`files`、`inlineBytes`、`estimatedTokens`、各分类估计值，以及 `budgetExceeded`（任一分类或总目标超出）、`incomplete`（省略证据）、`rotated`（本次主动换线程）、`indexed`（采用经验证的索引线索）。实际用量仍读 `usage`。

## 18 工作台原生线程和分项用量 · 2026-12-30

桌面工作台的 `WorkbenchUpdateSettings` 接受可选布尔 `nativeSessionV4`，经 `settings.nativeSessionV4` 及 `WorkbenchSnapshot.data.settings.nativeSessionV4` 读回。Phase 1 默认关闭，灰度启用后仍须成员配置 `sessionPersistence=true`。设为 false 停用 v4 原生恢复，`groupEngineV2` 只控制既有群聊派发逻辑，两项互不代设。工作台发送沿用原请求，客户端无权提交线程 ID。

适配器内部成功或可确认的失败末帧可带 `nativeSession.id`、`nativeSession.resumed`。Codex 取唯一 thread.started 的 thread_id，Pi 取唯一 session 的 id，Claude 取唯一 result 的 session_id。仅接受结构化 UUID。宿主只向活动和终态投影 `nativeThreadHash` 及 `resumed`，原生 ID 不进入消息。旧 Worker 和未开启持久化的成员保持原有执行能力。

成员 `telemetry.usage`、消息 `activity.usage` 按本次调用口径投影。总量为 `totalTokens`，有依据时另报 `inputTokens`（含 `cacheReadTokens`、`cacheWriteTokens`）和 `outputTokens`（含 `thinkingTokens`）。总数只算一次。部分观测标记 `partial=true`，缺报不填零。工作台用户消息 `routingUsage` 单列已尝试的轻量路由用量，未知为 null，未调用时无此字段。路由消耗不重复记入某个成员。

## 17 桌面群聊分页、附件与点名 · 2026-12-30

桌面主进程发起 `WorkbenchSnapshot` 时传 `pagedGroups=true`。群会话只传摘要、字符串序号和 `pagedHistory`，消息来自激活群的 `ReadHistory`。首个清单响应以 31 KiB 为预算。超出时 `partial=true`，窗口先绘制列表，再请求 `includeDetails=true` 取得完整资料后恢复布局。详情和消息可通过有界续帧返回，总接收上限 64 MiB。已提交的大响应发送可只返回 `accepted=true`，刷新失败不得自动重发。

群聊通过 `swarm.review('readHistory', {groupId, view:'workbench', limit:50})` 读取。使用返回的 `nextCursor` 作 `beforeSeq`，序号不转浮点数。每页 1 至 100 个序号，按旧到新展示。进度和回复共用序号，一起翻页并以角色区分。轮末同一序号可更新，按群 revision 刷新。超大补丁按 `seq` 与 `diffIndex` 取单个文件。未指定 view 的原接口、原生历史与受限 WebUI 不变。

工作区 `PrepareAttachment` 接受 path 或 1 至 32 个相对路径。选取、拖放或粘贴本机文本通过 `PrepareLocalAttachment` 传文件名和字节，不接受绝对路径。每份最多 16 MiB，凭据由宿主脱敏，超过预览预算返回 assetId。准备请求可带当前草稿的 `retainedAssetIds`，仅用于配额保护。上传和超限的附件列表使用认证后的 64 KiB 以内连续帧，正文请求上限不变。

点名选择写入可编辑草稿，用户按发送后才派发。`supplementBotId` 和正文解析的唯一有效成员必须一致，冲突或成员不可用时拒绝。

## 16 群聊派发与消息读回 · 2026-12-30

工作台的 `WorkbenchSend` 将显式点名和比较交给 `direct`。未点名时，`social_rollcall` 以无工具 chat 回复纯问候，`focused_task` 派一名主责，`staged_dag` 按阶段执行。各阶段内可并行，连续两阶段无进展后停止派发。在已启用成员超过 5 人的群中，前 4 人回复问候，其他成员列入待命通知。

`WorkbenchUpdateSettings` 接收布尔字段 `groupEngineV2`，在 `settings.groupEngineV2` 返回结果。`WorkbenchSnapshot` 在 `data.settings.groupEngineV2` 返回生效值。默认开启，关闭后未点名消息恢复全员自筛和原有 CoW 合回路径。

群消息的 `notice` 可带 `routeMode`、`routeTier`、`standbyBotIds`、`standbyBotNames` 或 `stalledCircuitBroken`。成员变更可带 `diffs[]` 和 `pathVerification`。前者记录路径、状态、增删行数和有界的 `unifiedDiff`，后者区分声称修改但未改的路径与未汇报的实际改动。核对对象是该成员的沙箱变更，写回结果另看消息状态。

## 15 DSH 受限调用 · 2026-12-29

DSH 的健康、模型和推理入口使用独立 headless 目录，以及相同的官方 CLI 和路由校验。只发送阶段允许传递原有启动凭据，检测不传。只有本地凭据模式加载 dsh-credentials.yml，源目录只读。无新外部接口。 见[实测记录](../.closed-loop/tasks/dsh-native-20261229/test-report.md)。

## 14 工作台单轮执行事件 · 2026-12-29

Rust 启动本地 worker 时追加 `--activity`，读取零到多条 `activity` 行与唯一末行 JSON。只接收处理、思考、工具阶段和受限的工具统计，末行可含 `telemetry`。探测和未加选项的调用保留单 JSON。工作台复用 WaitWorkbenchDirty 和原会话快照，运行时 `liveActivity` 归属当前轮次，群内按 runId 区分，无新外部接口。

## 13. 桌面会话与交互命令（2026-12-29）

- 单工具会话用主窗口的 `swarm:request` 创建。`createSession` 可携带 `profile`，工具必须与目标一致。发送时服务端再次校验工具、模型和权限。新会话的 `/model` 只读当前工具的真实目录，取消不发送。
- `swarm:commands` 返回命令来源与动作。Pi 的 `/login` 和 `/settings` 等选择器通过 `swarm:open` 携带 `piDialog`，主进程复核目录，PTY 只接受受支持的名称。输入仅在内置控制器就绪后进入对应界面。文本消息、命令和工具的工作目录分别处理，未知命令不会作为提示词转发。不执行聊天中的 Shell 字符串。浏览器登录的开始和取消传同一 `loginId`。
- `ListFiles`、`ReadFile`、`GitChanges` 与 `GitSides` 可使用真实群 ID 或已授权的 `project:<id>`、`session:<id>`。后两种范围只供查看，不能用于附件或写入。目录按身份重验，Git 行差异要求快照、分区和条目 ID 匹配。若 HEAD 依赖被拒读的硬链接对象，返回 `limited=true`、`stagedAvailable=false`，保留可核对的工作区差异。产物按会话和轮次读取。
- 直连 Bot 引用 AionCore `/api/providers` 已启用的供应商和型号。执行时读取凭据并校验接口地址，允许 HTTPS 和本机回环 HTTP，拒绝重定向与非预期凭据。适配 OpenAI 兼容 Chat Completions / Responses、Anthropic Messages 和 Gemini generateContent。每次调用单独核对输出和所需用量，不自动换用其他提供方。

## 12. 主界面和协作入口（本地试用）

原生 /guid、/conversation、/team、/assistants、/scheduled、/settings 继续使用 AionUi 现有 IPC 与 AionCore；/workbench 仅作为同一受保护 Layout 的子路由。主窗 preload 通过 swarm:request 连接本地 Rust JSONL 子进程。addProject 消费目录选择引用；scan 只接受已绑定的项目 ID，内部 importHistory 禁止 renderer 直接调用。原生终端以真实工具执行，并非普通只读问答；项目目录与工具身份由主进程核对。此为本机实现，不代表下文全部候选协议已上线。

## 11. 原版宿主与 Rust 协作协议（v1.4-design.1 · 待实施）

本节是候选协议。§8/9 是旧版事实；§10.1～10.4 的领域参数、错误、整份确认和授权语义继续有效，**不沿用** DesktopClient 直连库、同进程调用、v1 写信封、Iced 或早期通用 HTTP 路由。旧操作名不是开放接口。仅内部通信，不为第三方开平台。原工作台 IPC / Web / 原渠道不改，未调用协作不走此表。 勘误以本节为准：v2 的操作身份与运行身份不同，阶段字段按本节映射，旧 §10 描述的本机桌面通信、历史 groupId 必填和 v1 兼容写入只用于理解历史。各工具的原受众、源行与目标见开发设计 §4。

### API-26 · 传输、身份、幂等与版本（REQ-01～14）

- 本机：可信主 frame 调用专用 preload 的强类型动作，main 限定窗口、来源 URL、导航代次和消息形状；系统文件选择只给一次性引用。Rust 复核实例、作用域和对象归属。UI 不传 UID、原始根、代理地址、可执行指令、角色、令牌或“已批准”布尔作为授权。v2 独立目录下 runtime.sock、stop.sock，同 UID、目录 0700、文件/端点 0600、CLOEXEC；继承管道协商随机会话秘密，验证双向挑战、同包构建、bootId、协议和 review 版本，连接绑定主体和单调消息序，不在 argv、日志或 renderer 放秘密。重启撤销旧连接，失败拒绝，不向 v1 降级。 HashRouter 的片段或 renderer 自报会话都不能当作授权。由 main 在用户明确选择后，经原有已认证的只读会话查询重新解析 owner+原 ID+可用工作区；不向 React 暴露后台秘密。不能验证来源则不建立该绑定，不回退指定另一个会话。
- 帧 `u32be + UTF-8 JSON`，请求 64 KiB、响应 512 KiB（均按序列化字节，读长度后再分配）；严格字段与枚举。保留业务可选空值和缺失差异。大正文、原件、管理资源与完整输出用有界分块；源操作有大参数时先同通道上传带总长、散列和序号的临时块，每块原始 ≤32 KiB，每次上传先声明类型、总长度和上限，超预算拒绝；F-09/10 仍逐原件、总量、凭据与帧分别检查、同主体同修订完成后用不可猜一次性引用；拒绝乱序、重组越界、混版、过期与跨主体，未完成绝不投递。业务摘要按还原内容，非临时句柄。输入预算未知或资源不足返回 TOO_LARGE，不静默截断。只读查询分页默认 50、1～100，专用工具另列；时间戳 ms，跨 JS 大序号十进制串。 以二进制临时区持有上传内容，令牌绑当前连接、动作和主体；一次一份、闲置 60 s 或连接断开即销毁。块验证尽量走流式摘要，禁止用任意路径替代。响应也先按转义后 UTF-8 实测，不能假设 200000 个字符必在单帧内。
- 消息 `{v:2,requestId,op,body,intentId?}`；requestId 标识传输，写必带持久 intentId，群发送仍用 clientMessageId 且两者相等。绑定 `(actor,scope,operation,intentId)`，定序编码的版本、意图、不可变业务字段和授权版本入 SHA-256，排除等待和传输字段。先查当前可见权，再同键同参回原操作，异参 IDEMPOTENCY_CONFLICT；可见权已失只返拒绝。确认、渠道原始 ID、导入的既有领域唯一键仍成立，不通过改 op 绕过。主模型/Peer 由桥把原调用身份持久映射，缺可重放身份且有未决同意图时拒绝再发。 已跨请求边界的主体在调用前持久保存未决意图索引和稳定键，重启先按身份读回。UI 对未确认消息只存私有草稿与非授权引用，不能持久化可重复使用的批准票。临时引用过期不妨碍原键只查，不能重新解析出不同文件后重试。
- 成功 `{ok:true,requestId,data}`；受理 data 含 operationId、turnId/运行引用、state、deduplicated，非业务完成。失败 `{ok:false,requestId,code,error,fields?}`；字段只含可见对象和短原因。INVALID_REQUEST、DENIED、UNAVAILABLE、STALE、BUSY、TOO_LARGE、OUTCOME_UNKNOWN 等分别修正、撤权遮蔽、重检、重读、提示瓶颈、按可用块读、冻结原键。无匹配不能代替读失败。`OperationStatus{op,intentId,scope}` 返回已有状态和结果摘要，未见不代表未发生。终态和必要写审计同事务，失败/拒绝另记脱敏结果；审计不可持久化时拒新副作用，紧急停止仍收割并报告未决。 工具桥另保留 MCP isError 和 structuredContent.code/error。未受理派发兼容 status=failed，但无 runId、无运行历史；busy 附 global_limit、engine_limit、bot_limit 或 cwd_write_conflict 等可见占用原因，跨任务异档 multi_model_task_mismatch 单列。偏好损坏 settings_unavailable、总开关关闭 plugin_disabled 分开。原注册不等于所有受众均能发现。
- 普通 IPC 每帧读写超时 5 s、最多 64 个并发连接；慢操作先受理后查，监听/等待独立可取消，不持写事务；长等待以短查询/重新订阅续到业务截止点。停止专道仅受理有权的停止类命令，不与大帧排队。通知只带修订/脏标志，掉线不重发业务。只读取消清理游标和任务，不能把断开自动解释成用户停止。

**协议示例，仅示意字段，不是运行数据。** 已认证桌面：`{"v":2,"requestId":"q1","op":"ListGroups","body":{}}` → `{"ok":true,"requestId":"q1","data":{"items":[],"bots":[]}}`。同样请求从不受权 frame 调用 → `{"ok":false,"requestId":"q1","code":"DENIED","error":"当前来源不可用"}`；不启动服务或泄露名单。

| 稳定 ID | v2 操作、调用方与返回/约束 |
|---|---|
| API-01～03 | Ping 返回实例、版本、build、capabilities 与降级原因，非认证证据。ListGroups / ManageGroup(create,get,update,archive,restore,delete)，本机按 §8 和 F-01～03 校验；后四项带 configRevision，目录仅接受受控选择或显式解绑，删除二次确认。回群视图和新修订。 |
| API-04～07、17、18 | ReadHistory、SubmitTurn/SubmitWorkspaceTurn/SubmitArtifactTurn、StopTurn、WaitDirty、ReadSnapshot、MarkRead 按 §8/9 的分组和查询；WaitDirty 最长 2 s，watchSeqs ≤100，最近轮 ≤20。v2 文本或有效附件至少一项；比较改 `{botId,profiles:[完整档键]}`，旧 offline 仅兼容域。v2 将逻辑计划项展开为一个或多个分支派发，每枝回 dispatchId、slotId、branchKey、当前 runId（认领后才有）。原 API-17 增加 logicalItemId 和实际档键，不靠 receipts 数量推断整项完成。群写范围和附件原校验不减；StopTurn{groupId,turnId} 只按该轮所有根，回 stopping 或已证终态。 |
| API-08、09、13 | 受众拆成 API-27/28/29；不透传 /tools、HTML 或任意 IPC。管理界面与内联卡为同版受信资源，API-31 校验版本；本机桥只向指定主 frame 提供固定动作。 |
| API-10～12 | ImportPreview{sourceRef?} → batchId、sourceSha、localRev、逐项结果；ImportApply{batchId,sourceSha,localRev,selection,confirm:true} → 成功/冲突/异常明细；ImportStatus{batchId} 只读。过期或内容变化重预览。AuditPage{beforeAtMs?,beforeId?} 两项同现，限定本人。 |
| API-14 | 受信 IM 事件桥，条件见 API-30，当前不可启用；不是普通文本 ACP 指令。 |
| API-15、16 | 旧补丁查看/应用映射 API-20/23，旧直写失效；Delivery 是 Markdown 另存。ResolveTurn{groupId,turnId,action:"keep_success"} 仅无活动、无未决的 waiting_user 且有可交付成果时回 partial。 |
| API-19～24 | §10.2～10.4 同名只读调用、WorkspacePatch、checkSkills 等改为 API-26 本机私有操作，保留字段/重验/失效规则；游标为服务端绑定句柄。RunKey 按群或独立轮次判别，独立轮键为 {directTurnId,runId}，不传 groupId；独立提交仅用本机已核准的专用 rootGrantRef+grantEpoch，prepare/confirm/status 单独核本人、独立轮与原件，不伪造群锚；API-19/21/22 的群浏览、Git 与检索不向独立轮外推，群搜索不能查独立轮。 |
| API-24、25 | 随 D-17 与 D-16 均已撤销，不实现或协商默认技能清单、浏览器就绪或专用技能证明接口。任务继续走 API-26、DB-12 的主体鉴权、原子认领、授权与停止控制。 |

### API-27 · 受控主模型六项（REQ-03/04/14）

入口按设计 §4.1 原名分派；Rust 根据受信 sessionRef 派生主体、会话、项目与可调用集合，不采信 conversationId、cwd 或 runId 自证权限。本机直派和测试可不传群；只有同一授权域的引用可解析。新增 EnterCollaboration 判别联合：direct/test 允许无 hostRef、projectRef，delegate 必须有可验证的 hostRef。回 scopeRef、配置修订和状态。管理页 DirectSubmit{scopeRef,botId,task,profileKeys?,rootGrantRef?,contextRefs?} 和原会话显式委派 DelegateSubmit{scopeRef,task,controllerRef,allowedBotIds,contextRefs?,budgetRef} 由本人签发，各带外层 intentId。controllerRef 绑定本次选择的、已获准的主模型；受理响应含 directTurnId，本机列表 DirectHistory{hostRef?,before?,limit?} 按本人隔离，详情 DirectSnapshot{directTurnId,revision?}，不合格不外发；显式退出撤销界面与新委派资格，已受理运行按原授权独立收尾，不撤其必要交接通道。会话重入重验后关联原卡片，不靠原会话正文匹配。

- `list_bots(includeDisabled?)` 省略 includeDisabled 默认包含已停用的可见角色，显式 false 只返总开关与角色开关都开启的项。保留 enabled、effectiveEnabled、pluginEnabled、settingsError?，不等于健康/执行许可（Z/mcp/runtime.ts:355–379）。`dispatch_bot(botId,task,cwd?,conversationId?,context?,timeoutMs?,idleTimeoutMs?,waitMs?,isolationMode?,writeScopeGlobs?,forbiddenPatterns?,objectiveGates?,supervision?,dependsOnSlots?,requireMcpHandoff?,multiModel?,models?)`。task 非空，conversationId 去空白 1～128；cwd 只解析本人已授范围。isolationMode=cow/shared/readonly，globs 和禁改各 ≤32、门禁 ≤16、依赖 ≤16、supervision=one_for_one/rest_for_one。门禁按 Z/shared/validation.ts:315–355 严校；模型选择器 2～5，明确 false 禁带 models。未指定按单档，显式 true 未列档取已配合法完整比较集，少于 2 拒绝。默认等 60000 ms、允许 0～150000 ms，0 立即返回，超等待保留原运行。返回 runId、rootRunId、slotId/epoch、状态、交接/报告及完整输出引用，多档逐枝返回。
- `get_bot_runs(botId?,runId?,projectId?,rootRunId?,limit?,waitMs?,afterEventId?,includeChildren?,includeFullOutput?)`，1～200；按 runId 等待默认含子树，显式 false 只等节点；无等待立即返回。带事件序号增量、当前代关联、输出引用与可见项目摘要。主模型输出遵循 Z/mcp/router.ts:128 的 900 KiB 上界，超过物理帧分块后在受信桥还原，超过业务界限保留后续读取引用。 只有 runId 等待才作用于节点/树；普通列表按 Bot 和项目先过滤再截取。rootRunId 为物理根或 conv:<conversationId>；精确树查询仍受 projectId 约束，不按普通 limit 丢枝。可用 projectId 只在权限域内解析实际项目、__all__、__unattributed__。返回 projects（项目标签、活跃树、运行、异常、总树数、末活动）、trees（投影树与标题）、runs；精确 runId 默认另有 childRuns、treeSummary 及事件续点。异常只计 failed/timeout/denied。最近 24 个会话标题只在普通列表解析，取本应用可信标题缓存，可停用，禁止读插件 hook 或原 IDE。
- `hot_swap_slot(slotId? 或 runId?,newBotId?,revisedTask?,progressSummary?,inheritPriorSandbox?,reason?,waitMs?)` 两键同时给须匹配；进度 1～3000、原因 ≤400，默认不等待，回旧/新运行和代次。`cancel_bot_run(runId?,cascade?,all?,projectId?)` 默认只直接取消所选 run，父收尾另清直系孤儿；cascade=true 按目标物理根取消整树，不是从该节点向下截取；all=true 仅有明确批量许可，projectId 限定它，拒混用单项和全部；先按可信范围固化清单，回逐对象接收/已终结/待核。会话和群停止另走 API-30。`open_bot_manager(view?)` 仅 bots/runs/health/live，默认 bots；管理资源收到同版完整 managerPayload、view、botsCount，主模型只收到授权可见的打开结果与安全摘要，无新增管理工具。窗口级快照不得塞入模型上下文。 换代执行前必须核受权选择对应的 expectedEpoch、expectedRunId；新宿主把校验条件置于桥内受信操作信封，不由模型传入目标权限。同意图超时只查，不从迟到旧 runId 自动换掉已有的新代。

**独立工作区的批准与应用（API-20/23/27）。** 只有本人在直派/测试/委派页的系统选择器显式选择工作根与范围，Rust 才签发 rootGrantRef，绑定 actor、scope、目录身份、允许的档与路径、策略摘要和 grantEpoch。拒绝按 cwd 自举权限；无绑定的对话仍可运行。受理后由服务端把冻结引用绑定唯一 directTurnId，扩权须新意图，撤权先增 grantEpoch。模型、Peer 或 Web 不得签发、确认或变更。

- 独立运行详情展示“本轮变更、收据”；`changes/readChange` 使用 directTurnId 与 runId，不附 groupId。只读不建票。`WorkspacePatch` 的 prepare、discard、confirm、status 沿 §10.3 对应同名业务参数，**用 directTurnId 替换 groupId+turnId**，一旦同时出现即拒；传输统一 API-26。响应回 scope=direct、directTurnId、runId、patchId、版本、实际全部变更路径与状态。准备和确认均须重新查 DB-12 的独立证据链与 grantEpoch；确认不允许另给路径或调换分支。
- 只有合格的独立提案或当前重新核验通过的历史冲突可以 prepare。原门禁失败、被替代、已经完成、许可未知和撤权分别只读或冻结。错误回执、一次票、核账、已完成同参返回原结果均与群规则一致；只保留必要收据，不自动补发。与群消息定位、群文件树、Git、跨群搜索、原 A 工作区编辑和 Markdown 另存分开。

### API-28 · 本机管理 24 项（REQ-02/06/14）

原名与受众逐项见设计 §4.2。配置写带 expectedRevision，重复提交沿用原 intentId；外层授权仅存 Rust，用户确认通过绑定摘要与动作的短期引用传递。一次只调用一个明确管理操作。授权、确认和配置修订由 v2 外层绑定，不附加给模型。

- `bots_list() / bots_create(input) / bots_update(id,patch) / bots_delete(id)` 依设计 §5.1 逐字段，返回读回配置/删除结果和修订；`bots_check_health(agent?) / bots_agent_options(agent?,refresh?)` 返回构建、路径、认证证据等级、可用档与警告。`bots_test_dispatch` 输入同直派的 botId、task、cwd、context、时限、比较子集，默认等 60 s，不绕工作区策略。 本人 managerPayload 还含 bots、enabledCount、effectiveEnabledCount、pluginEnabled、settingsError?、buildId、uiBuildId、loadedAt、locale、theme、pluginVersion、pluginSettings、updateStatus 与可用引导状态；总开关关仍能管理与查历史。过期快照不能覆盖较新的角色改动。失配只读提示，不连接原插件。
- `bots_set_all_enabled(enabled) / bots_set_plugin_enabled(enabled,cancelActiveRuns?) / bots_set_locale(locale) / bots_update_settings(theme?,locale?,autoUpdate?,maxConcurrentPerBot?,maxConcurrentGlobal?,maxConcurrentPerEngine?,maxRunsRetained?)`；总开关取消默认否；回有效值、来源、影响数和实际取消集合。并发及保留按 F-06。
- `bots_onboarding_status() / bots_onboarding_detect(autoWire?,undismiss?) / bots_onboarding_install(tools) / bots_onboarding_dismiss(dismissed?)`；仅设计 §9.1 五类，安装数组 1～5，按项去重。回 firstRunPending、dismissed、扫描时间/状态、activeInstalls、工具阶段、已装版本、认证提示、关联角色和脱敏失败。安装为异步写。
- `bots_run_history` 复用 API-27 查询，加 afterHostConversationSeq 走标题/会话变化等待（默认 15 s、最多 25 s）；`bots_run_events(rootRunId,projectId?,runId?,afterSeqByRun?,limit?)` 每运行非负游标，每运行默认 120、范围 1～300，事件按源约 256 KiB 预算，保留每流首条可超出软预算的语义，超物理帧分块（Z/mcp/router.ts:4934–5021），rootRunId 同时支持物理和 conv: 聚合键。回 {rootRunId,streams:[{runId,events,nextSeq,earliestSeq,hasMore}]}；只推进实际返回的节点序，缺口读回、未发送的流不跳过；授权域内项目不匹配回空流，失权则拒绝，不把上次不完整页跳过。`bots_cancel_run` 同 API-27 的停止选择；`bots_retry_run(runId,botIdOverride?,cwdOverride?,waitMs?)` 默认不等，回 retriedFromRunId 与新运行。`bots_diagnose(runGc?)` 默认 dry-run，GC 另需匹配预览与批准。
- `bots_check_update(installIfAvailable?) / bots_install_update(forceWhileBusy?) / bots_read_ui_chunk(chunkIndex?) / bots_reload()` 详 API-31。工具名中的 plugin 等仅为兼容，不指向原插件。

### API-29 · 子任务工具（REQ-03/04/14）

每个进程按授权独立令牌，绑定 boot、run、父链、根、epoch、到期和 allowedToolNames；服务端仅留指纹，换代/退出撤销。保留 MCP JSON-RPC 工具发现、调用和命令行等价入口。支持 stdio；需要 URL 的受信宿主用当前运行专属回环、短期凭据、来源和请求上限，仅该运行有效，不是远程监听。无工具档不注入；不可限权的传输不启用。

- `submit_handoff(status,summary,artifacts?,evidence?,openIssues?,unblock?)`：四态见设计 §6.2；摘要 1～6144 UTF-8 字节，产物 ≤16（路径 ≤512、kind=file/screenshot/report/diff/other、note ≤240），证据及未决各 ≤8 项、每项 1～240，解阻 ≤400。路径按工件权限解析，不读任意本机文件。回 accepted 和来源，不是退出凭证。 按 API-26 逐次幂等，允许新序号更新 partial；父仍活跃且当前代正确，done 检查直接子项和更新必须同一事务。失败 active_children_pending / handoff_persist_failed 不返回成功；冲突重读。四态判定和窄例外见设计 §6.3。 同一意图重放无重复事件。
- `peer_list()` 按设计 §6.3。`peer_call / peer_dispatch` 共用 botId、task、cwd?、context?（≤8000 UTF-16）、fromRunIds?（≤6 同树）、timeoutMs?、idleTimeoutMs?、idempotencyKey?（1～128）、multiModel?、models?；Peer 输入层 0～3600000 ms，进入调度按有效时限再验，禁止绕 F-14。同步 call 和 batch 的每个项首段等 150000 ms，若仍在跑继续跟随当前代等到终结或取消，不能把首段到期当异步成功。异步 dispatch 设置 waitMs=0，回 runId、botId、agent、permissionMode、status、startedAt，多模型逐枝；HTTP 生命周期结束不取消（Z/mcp/router.ts:1073–1086,1140–1174）。`peer_batch(calls,concurrency?)` 各 1～5，默认取调用数，并行上限取两者较小值，逐项校验/去重并按序返回。沿源 peer-bridge.ts 的命名空间：显式键按父 runId + call/dispatch + key 分开，批内 call 复用同一 call 域；未传键以桥的原始请求 ID 和项序号去重。受理前持久绑定参数摘要，重放不得重复扣费，异参拒绝。
- `peer_wait(runIds?,mode?,waitMs?)` 指定 1～10 项，省略取未被替代的直接子运行；默认 all，any 在省略集合且有在途项时等待这些项中新完成者，空集立即结清。与 dispatch 不同，**0/缺省为等到满足**，正数 ≤3600000 ms，超时回 settled=false 和各项当前代次；取消/撤权随时中断。`peer_read(runId,offset?,limit?)` JS UTF-16 偏移非负，默认 0/4000、限 1～8000，回 text、nextOffset、totalChars、totalBytes，字符边界与截断位置可续。`peer_hot_swap` 同 API-27 换代字段，默认等待 150000 ms，只允许同根、本人仍活跃且 sourceRun.parentRunId 等于当前调用者 runId 的直接子槽。
- 所有 Peer 交接最终编码 ≤8192 UTF-8 字节，摘要优先、标明省略；逐段不足时调整 nextOffset，不丢身份或将半段当完整。禁止按客户端提供的 root、路径或项目任意取回。 长调用有 progressToken 时按源每 20 s 发 notifications/progress。业务等待期限、连接超时和工具桥 timeoutSec 不互代：timeoutMs=0 时桥上限 3600 秒，否则 min(3600,max(60,ceil(timeoutMs/1000)+30))；桥断线的未知结果只查原键。peer_read 按 UTF-16 请求、UTF-8 传输预算切片，不把越界代理对拆成乱码。

### API-30 · 事件、停止与远程（REQ-01/03/05/06/12/13）

宿主 `HostChanged{hostRef,title?,projectRef?,seq}` 只更新原窗口可信会话，`Watch{scope,revision,afterEventId?,watchSeqs?}` 回 dirty 或超时；逐节点序与群修订不同。`StopSelection{kind:session|project|all,ref?,selectionDigest,confirm:true}` 仅对服务端签发的短期受权清单生效，只有可信入口签发选择，列出本次受影响物理根、节点和活动数，新增独立根或归属变化不暗中扩大；身份漂移则要求重看，已受理后只在固定物理根内收尾；按对象查 OperationStatus，群顶栏不得调用。独立任务可 StopDirect{directTurnId}，执行同轮级栅栏；管理单节点/物理根则用 API-27/28。回执区分 alreadyTerminal、cancelledRunIds、pending、unknown、warnings，不以 cancelled=true 单独判物理退出。受限 Web 仅用 [webui.md](webui.md) 同源验证、一次码 120 s、单会话最长 1 h、撤权即时断流；在既有授权子集映射 WebSubmitTurn、WebStopTurn、历史及受限拓扑，禁管理、技能和本机读写。IM 最小事实 `{provider,account,channel,sender,originalMessageId,verifiedAt,bindingRevision}` 由可信适配器提供，跨群重投同原始 ID 不重派；缺任一身份/重放保障拒绝。未实证不开放。

**协作 Web 的两侧入口。** 复用 S/access.rs:44–91、756–889、961–1036 的原范围，拒绝把原版 Web 凭据用于此端。

| 方向 | 请求与返回 | 权限和失败 |
|---|---|---|
| 本机 → Rust | Access{action:status/open/close}。status 返回 enabled、imEnabled、origin?、proxySeen? 与新增脱敏 proxyReady/reason；仅 open 首次成功返回 loginCode、expiresInSeconds=120。 | 校验受保护 webui-proxy.json，不能在状态或日志中回显 proxyKey 和原始登录码。open 也是重新开码，先告知会撤旧会话；同意图回执丢失只查状态，不重复开码，不落明码。close 失效会话并摘 socket；im 仍拒绝。 |
| 浏览器 → HTTPS 专用域 → webui.sock | GET /、/app.js、/style.css 只映射签名构建的三个静态文件，拒绝未知路径，无 SPA 通配回退。 | 即使静态文件也先验可信代理；维持 no-store、nosniff、原同源 CSP、拒绝嵌入、每响应 ≤512 KiB。网页不含用户配置。 |
| 同源 API，前缀 /api/swarm | POST /login{code}、/logout{}；GET /groups、/groups/:id/snapshot?turnId&watchSeqs、/groups/:id/messages?beforeSeq 或 afterSeq 或 seq。 | X-Swarm-UI:1、Host、Origin 和代理校验；一次码换单会话，按 30 条分页和最多 30 条 watch 回读。显式列出允许字段，不能序列化新增内部快照。响应前重验会话。 |
| 已授权网页提交/停轮 | POST /groups/:id/turns 仅 clientMessageId 与 text；POST /groups/:id/turns/:turnId/stop 仅空对象。 | 可信服务指定来源，受理回 202、已终态停止回 200；登陆/读/发/停沿 60 秒 6/120/12/12 预算。断线后只查历史和状态，不自动重发。 |

### API-31 · 版本、资源、技能与恢复（REQ-06/10/11/14）

更新检查沿用 Z/mcp/updater.ts 的 SemVer 预发布排序、代理与 NO_PROXY 匹配、凭据脱敏、超时取消；代理仅限本人授权的更新请求，不传给模型。候选清单校验平台/签名、服务与 UI 构建、协议与库版本、注册全集及资源摘要。检查返回 currentVersion、latestVersion?、autoUpdate、activeRunsBlocking、phase、restartRequired、reloadRequired、失败阶段。phase 为 idle/checking/up_to_date/available/downloading/staged/applying/applied/restart_required/error。更新与重载单飞，候选无效不停止；成功依设计 §9.4 出清并切换。读取管理资源默认块 0，每块至多 200000 UTF-16 单元，回 uiBuildId、chunkIndex、totalChunks、chunk；传输层再分帧，重组前后验版本和整包签名，旧块丢弃。保留资源列举/读取/订阅与变化通知；不动态放权执行网页。换版时原有写回审批票不得跨版本复用。升级回执未知只查生效指针，无业务重发。 重载结果另含 reloaded、codeChanged、uiChanged、previousBuildId/buildId、previousUiBuildId/uiBuildId、loadedAt、cancelledRunsCount/Ids、notificationWarnings?、cancellationWarnings?；安装成功和当前运行版本不是同义。无效候选回 reloaded=false 且不触发停旧。只通知变化的工具目录、资源目录和已订阅的变化资源，通知失败不能伪造历史已持久化。

**UI 包协议补充。** Z/mcp/runtime.ts:1312–1337 提供的原载荷是 manager.html 文本，不能在受信 Electron 页面执行。新宿主同名方法沿用块顺序和上限，新增受信元数据 `{format:"swarm-view-v1",uiBuildId,uiAbi,totalChunks,utf8Bytes,sha256,signature}`。完整 UTF-8 文本包含可渲染的管理各页和内联卡声明；签名清单覆盖实际内容摘要、版本、ABI、平台与组件集合。跨块保留原序，拒绝混版、重复冲突、越界、缺块、未知组件/动作、远端 URL、脚本和过深结构。Rust 校验整包后经固定视图模型交给 A 已编译组件，禁 eval、动态 HTML、任意插件模块加载。分段读取不是只返回 manifest。

候选在无写权阶段先验证服务、UI 和可达操作。ABI 可兼容时原位替换声明与同版服务，刷新租约并原位恢复界面上下文，保留旧资源至校验结束；需更换解释器/原生组件时准确回 restart_required，等待整包更新，不能虚报 reloaded。原有服务或 ABI 无法提供等价结果标“不一致”，不能把热重载删成只有检查版本。

---

## 10. 桌面审阅、定位与默认资源（v1.4-design.1 · 待实施）

本节为[当前设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md)的领域参数。传输与权限按 §11，§8/9 是旧版实现证据。API-19～23 仍按受信范围分域；API-24（D-17）与 API-25（D-16）均已退役，不为默认技能或自选技能增设预装或放行接口。

### 10.1 通用约定

- `DesktopClient` 绑定当前私有实例和本机所有者，调用者不能传 UID、数据根、可执行文件或任意绝对路径。领域入口自行开只读连接、核群和对象；UI 已显示不是授权。仅对 `status='active'` 且当前实例可见的群返回结果；读文件还需有效绑定、目录身份和当下读权限。拒绝伪造 ID 组合，不回显其它群是否存在。
- 逻辑字段以下用 camelCase。ID 沿用原不透明标识；seq/revision 为规范十进制字符串，seq>0；偏移均为原 UTF-8 字节、左闭右开。`Binding` 是 groupId、bindingEpoch、directoryIdentity；后两项由服务端读回，比对而不采信客户端。`RunKey` 是 groupId、turnId、runId，派发/分支/epoch 从账本查。可选值缺省为未知/不适用，不填 0。摘要为小写 64 位十六进制 SHA-256，例中用变量名表示。
- `requestId` 关联单次操作；`viewEpoch/queryGen/selectionGen` 只作窗口内丢旧和取消，不作权限。续页游标是本进程的类型值，绑定查询、来源及代次；不同对象、过期或伪造须重读，不跨重启使用。每页默认 50，1–100；正文分块默认 32 KiB、最大 64 KiB，在字符边界切，返回下一字节或无。标签、路径、正文、Git 内容都作不可信纯文本，禁解析成命令或远程资源。
- 窗口收到 `Cancelled` 静默废弃；`Busy` 允许本人重试；`Stale` 作废目标与旧确认；`Unavailable` 移除失权对象；`ReadFailed` 留原入口，不能映射为空；`Unsupported/TooLarge` 带原因和可用显示范围。可恢复错误保留独立草稿。未发生写入的查询可重读，已发确认超时只查原键。节流、时限、脱敏审计见设计 §8、DB-08。

### 10.2 本机查询

| ID / REQ | 操作与输入 | 成功结果、分页及失败语义 |
|---|---|---|
| API-19 / REQ-08 | `listFiles(groupId, binding?, parent, name?, cursor?, limit?)`；根为相对空串，name 去首尾空白，空值按单目录列举，非空按文件名在根内分批查找；`readFile(binding,path,version?,offset?)` | 首次返回 Binding、条目 `{relativePath,kind,version}`、next 和 complete；version 绑定身份、长度及变化戳，读取后附字节摘要。只读预览回 kind、text、next、truncated、reason；非文本不执行。未绑定 `NoWorkspace`，变更 `Stale`，部分目录失败 `complete=false` 带数量。选入附件/授权由独立显式操作重读并走原校验，不接受预览文字替身。 |
| API-20 / REQ-03/04/09 | `changes(groupId,turnId,runIds?,cursor?)` 按批最多 20 个可见运行，省略则按轮分页；`readChange(runKey,revision,path?,mode,offset?)`；mode 为 lines 或 raw，raw 针对整份原件 | 每项回 RunKey、dispatchId、botId、slotEpoch、modelKey、senderModel?、anchorSeq?、originalStatus、publication、availability、revision?、files。files 为相对路径、旧/新存在位、kind、行尾状态及 `counts?:{added,removed}`。revision 绑定目录代次、patchId、原件及清单摘要。lines 返回核验的两侧字节窗口与总长；raw 返回原件块。两种布局共享一份行映射。无变更须有正证；运行中、无产物、已清理、拒读、损坏、未决分别返回；无授权不回路径/正文。无提交权，读操作绝不登记待确认。 |
| API-21 / REQ-09 | `gitChanges(groupId,binding?,cursor?)`；`gitSides(binding,snapshot,section,entryId,offset?)` | 首次自行核绑定，不依赖文件页。section=staged/unstaged/untracked/conflict；回 Binding、snapshot、条目 {entryId,section,path,status,sides,comparable,reason?}、next、complete、limited。entryId 是本批已授权路径键，不收任意路径、ref、OID 或仓库参数。只对同一快照已列出的可比项返回两侧只读块及版本；重核不符 Stale。无 patchId、授权、发送或应用动作。 |
| API-22 / REQ-03/12 | `searchHistory(needle,cursor?,limit?)`；`locateHit(key,needle,bodySha,hitRange)`；`readHitBlock(key,bodySha,offset)` | key=groupId、turnId、messageId、seq；每项另含 groupName、senderName、createdAtMs、runId?、snippet、hitRange、bodySha。按 DB-05 增量回 items、next（不透明内存句柄）、complete。只在 complete 且累计确无命中时显示无匹配；未完成即使 items 为空也须继续。定位回同快照的群、指定轮、锚点及前后各最多 12 条摘要、正文命中块与翻页边界；其它分支惰性批取。重验原词、范围、归属和全文摘要；失效 HitGone，不跳近邻。后续分块均核 active、key 和摘要。 |

**Git 状态。** NoWorkspace / Unavailable（未绑定、无权）、NoRepository（边界内没有入口）、OutsideBinding（已有证据证明外指）、Unsupported / TooLarge（受限）、ReadFailed（含对象损坏或缺失）、Stale 分别处理。只有完整且不受限的授权范围枚举才可报该范围无变化。内部元数据不走 API-19 通用路径，不允许从此入口读 .git。清单键及续页绑定身份、策略、批次，跨群、换批、改区段均拒绝。见设计 §4。

**搜索时序。** trim 后空白双端短路；查询、页和定位必须携带当前视图与查询代次，点击再加选择代次。页增量和游标一起接纳，取消或旧代全部丢弃。可见结果重验与锚点失效见 DB-05、设计 §5。例：`searchHistory(" Cargo.toml ",None,50) → Page{items:[hit,…],…}`；`locateHit(hit.key,"Cargo.toml",hit.bodySha,hit.hitRange) → Located{group,selectedTurn,anchor,context,…}`；若中途归档则 `Err(HitGone)`，没有部分消息或切群事件。相同补丁散列的两个 RunKey 仍各回一项。以上不改 ReadHistory/ReadSnapshot 的 Web 投影。

### 10.3 API-23 / REQ-04、09：整份应用

- **发布并发。** `prepare`、`discard`（含 `rejectBatch:true`）、`confirm` 和 `status` 均不进入全局 PUBLISH 队列。新确认与自动合回按物理目录身份互斥，自动合回在交换前持有该目录的锁并检查未决写入；已完成确认的幂等读回不取目录锁。
- **兼容性。** 按 §11 的 v2 私有信封和严格字段校验；正向 64 KiB、反向 512 KiB，超界按授权分块或拒绝。同包、实例、权限、review 版本和审批票必须有效；旧客户端、跨实例或跨版本票不得发新写入。禁止协议降级，不复用停止端点。个人技能列表、加载情况和调用次数不参与握手、发起、替换、恢复或发布。
- **申请。** body=`{action:"prepare",groupId,turnId,runId,revision}`；revision 是 API-20 核准的完整原件版本。只有符合 §3.3、DB-06 才在私有库登记预览并签发一张票；回 `{ok:true,runId,patchId,sha256,revision,changedPaths,originalStatus,canApply,reviewId?,expiresInMs?,applySeq?,reason?}`。applySeq 为待确认代次（十进制），有效期最长 300000 ms，票只在内存。无资格不发票；不返回绝对路径或整份正文。旧 preview 走同一纯读校验，禁写锚点、禁恢复，canApply=false，超帧 RESPONSE_TOO_LARGE。原 Delivery 另走 Markdown 分支，不接工作区票或由 target 形状自动选操作。
- **退出。** `{action:"discard",groupId,turnId,runId,reviewId}` 只作废该主体匹配的未消费票，重复无副作用，旧取消绝不注销新票。窗口立即清本地授权；断线未确认作废不等同已撤销在途命令，服务端超时淘汰，重入必须重看。响应乱序丢弃并撤销返回的旧票，不因退出生成 confirm。
- **确认。** 仅本人核对清单后传 `{action:"confirm",groupId,turnId,runId,patchId,sha256,reviewId,applySeq,confirm:true}`。禁传子集、目标根、策略、Git 键或补丁文字。先核来源、可见性和业务键/原件，已完成同键同参回原结果（旧客户端无票也仅可读完成回执），在途/未知只查；其余要本进程未消费且前序匹配的票，抢占与结算按 DB-06。无票 REVIEW_REQUIRED，异参或代次冲突拒绝，不变更原操作。回 `{ok:true,runId,patchId,applySeq,deduplicated,publication:"applied"}` 只代表当次已发布，不保证当前磁盘未变。
- **状态。** `{action:"status",groupId,turnId,runId,patchId,sha256,applySeq?}`，无票。核本人、归属和可见性后按原键返回当前 applySeq?、publication=notRecorded/queued/starting/applied/rejected/unknown；旧代查询须区分当前代次，不把新结果归给旧确认。失权不回文件。不排在 PUBLISH 后；notRecorded、断线、超时都不是未受理证明，不重发。POLICY_REVOKED / PATCH_CHANGED / REVIEW_REQUIRED / ARTIFACT_INVALID 禁用旧确认，WORKSPACE_UNKNOWN / OUTCOME_UNKNOWN 冻结相关操作。错误沿 `{ok:false,requestId,code,error,fields?}`。S-06 的两项各自应显示 `changedPaths:["Cargo.toml"]` 而非两条授权路径；任一票不能给另一项使用。

### 10.4 零额外预装技能与自选能力

- **API-24 / REQ-06、10**：编号保留，原默认 `ego-browser` 检查与 `browserReadiness` 接口随 D-17 撤销；不随包预装或登记 `ego-browser` / `ego-lite`，零触碰个人宿主既有浏览器与 6 处软链，用户如需浏览技能通过 AionUi 原生 Skills 入口自选管理。
- **API-25 / REQ-11**：编号保留，原拟议流程取消。`ponytail` 不列在必装清单、不参与协议协商或默认检查。用户通过 AionUi 原有 Skills 机制自选；未选、缺失、禁用、不可用不能产生任何专属的开发或审查拒绝。显式选择失败时按现有机制反馈，不得暗中重放任务。

## 本机工具与手动确认（0.8 Iced 增量）

- 工具检查和逐项升级只在桌面本地操作，不新增 UDS、WebUI 或模型可调用接口。Admin.health 仍按 Bot 检查路径，不执行用户命令。界面按首个可执行路径检测，公开版本源失败不推断已最新。
- WorkspacePatch / Delivery 确认重试的 `deduplicated:true` 指历史交付已结算，不证明目标当前内容；桌面显示“本次未重写”。重启未确认的写入仍返回 WORKSPACE_UNKNOWN，不能凭清单状态认定成功。

## 9. 本机订阅执行与工作区授权

- `ReadSnapshot` 的 `recentMessages[]`、`watchedMessages[]`、`selectedTurn.runs[]` 和 `ReadHistory.items[]`（含按 runId 读全文）新增可选 `senderModel`。仅来自本次运行的回答记录，缺失、空串、纯空白时省略。旧报文仍可读取。桌面在昵称旁显示，Markdown 使用发言时保存的姓名和模型；没有记录时不拼分隔符。派发的 `modelKey` 是目标，不是回答证据。受限 Web 消息和运行投影不增加 `senderModel`。
- 同一群、同一 Bot 重选比较模型时，只有最新读取可更新勾选。读取失败时须重新选择或主动取消，不会转为普通写入。执行前按 `model/list.nextCursor` 查到目标或末页；循环游标或畸形页按协议错误处理，只有合法遍历结束仍未命中才报 `MODEL_UNAVAILABLE`。
- 回程候选、执行许可和交接前都检查已结算来源与原授权边；撤权不得改派。只有仍可恢复的当前失败进入人工替换。替换槽触发不可恢复错误时保留成功兄弟、失败报告，按实际结果结束，不留空候选等待。

以下仅适用于显式启用的本地隔离实例，覆盖第 8 节相应限制；已交付的离线包不变。沿用同用户私有 UDS、原请求信封及幂等键，不增加 HTTP 或 WebUI 权限。

- `daemon` 与 `swarmbot-ui` 都需指定独立的绝对 `--data-dir` 和签名原生程序 `--codex-bin` 才能启动订阅执行。拒绝默认产品根及其父子路径、原插件保护区、离线故障开关。守护进程可设 `--peer-depth 1..5`，默认 3，第一层专职成员计入深度。`Ping.codexEnabled` 表示启动配置，不是在线保证；桌面发现模式不符不发送。`Admin/health` 分别显示路径、登录线索和执行能力。
- `SubmitTurn` 保留普通对话。明确点名只运行目标成员；未点名由群主直接回答或公开计划、成员执行、群主汇总。真实对比传 `comparison={mode:"codex",botId,models}`，同一成员 2–5 个不同模型，必须含主模型，其余来自已配置的 Codex 附加模型。读取失败不撤销对比选择，也不降级为普通提交。离线对比仍用 `mode:"offline"`。
- `SubmitWorkspaceTurn` 的 body 为 `{request,configRevision,scope:{paths,policy}}`；request 沿用 SubmitTurn，configRevision 是当前群配置 UUID。paths 为 1–32 个唯一安全相对路径。policy 字段为 `write_scope_globs`、`forbidden_patterns`（PathGlob / ContentLiteral）、`objective_gates`（FileExists / FileSha256）和可选 `max_total_tokens`。未知字段和未获准的命令门禁不放行。桌面逐轮确认，路径用英文分号隔开，**这些文件的内容会发给 Codex**；只读对话不会自动授权工作区。发送结果不明时重试原信封和原 clientMessageId。
- `ReadSnapshot.selectedTurn.workspaceTurn` 来自提交快照；缺省为 false。`WorkspacePatch` 预览传 `{action:"preview",groupId,turnId,runId}`，返回 patch、report、canApply、path、patchId、sha256。确认传同一组 ID、`action:"confirm"`、`confirm:true`、patchId、sha256，不接受另选目标。仅可应用分支通过复核后才合并，重复确认读回原结果。不同于 `Delivery` 的 Markdown 新建及 `SubmitArtifactTurn` 的离线交付。
- `ReadFailureReports` 提供候选，`ReplaceRun` 只处理指定失败槽；对比分支和 Peer 回程不能换人。沿用 `StopTurn` / stop.sock。缺少结果或出清证据时保持 OUTCOME_UNKNOWN；同目录有未决写入时返回 WORKSPACE_UNKNOWN，不自动重发。

## 8. v0.8.0 本机接口（取代前述切片的未实现说明）

仅同用户、私有 UDS v1，每帧 4 字节大端长度再加 JSON，64 KiB 请求、512 KiB 响应。runtime.sock 处理一般命令；stop.sock 只收停轮。Ping 不查群，WaitDirty 先订阅后复查，最长两秒。提示不是状态，以 ReadSnapshot 为准。ReadHistory 以 groupId 和 beforeSeq / afterSeq 作键集翻页，seq / runId 取单条，MarkRead.throughSeq 不跨群、不倒退。

- InstallOfflineTeam：显式安装三位离线助手，不覆盖；ManageGroup 的 create / get / update / archive / restore / delete 分开，变更要匹配原 configRevision；工作区绑定本身没有写权限。
- SubmitTurn：消息带 clientMessageId。点名仅派指定成员；不点名先公开唯一计划，再派工汇总；正文首词 /直答 为离线直答。attachments 最多四项，每项为文件只读预览（2048 UTF-8 字节上限）或带群修订的工作区相对引用，路径不是文件读取指令。仅一位成员可 comparison，mode=offline，strategyKeys 选 2–5 个，不是真实模型。
- SubmitArtifactTurn：额外封装 {request,configRevision}，与普通发送区分幂等。在本机明确确认、绑定未变、写档位和权限通过时，宿主为成功成员各建一个固定名 Markdown。比较枝只留独立补丁。Delivery.preview / confirm 绑定群、轮、可选 runId、patchId 和 SHA-256，二次确认，拒绝覆盖。同一已应用补丁以原参数再次确认返回 deduplicated=true 和原路径，不代表文件至今仍存在。ReadFailureReports 和 ReplaceRun 只对可信失败、已出清的槽位开放替换。
- 桌面发送回执不明时，按群在窗口内保留原操作、配置修订、正文、附件、对比与键；切群不改变，另起草稿需确认，不自动发送。关闭应用后请先读回历史核对。StopTurn 可以在成员文件发布期间受理；已进入原子提交的写入不承诺撤回。未取证不能显示已停止。
- Personal 处理个人和团队会话、本地笔记与个人计划；文件选取留在原生窗口。Admin 管理助手、只读健康检查和两步导入。Settings 配置、诊断、预览及令牌确认清理。Access 管理 WebUI，详见 [受信代理及认证](webui.md)。Web 不提供工作区写、任意命令或管理入口。真实 CLI、付费模型、外部命令和 IM 关闭。

> 下方为原设计与历史切片。现行范围以本节和最终验收清单为准。

---

> 本文是待实施契约。首版为个人单所有者工作台，不提供第三方开发平台，不改 AionCore。稳定编号保留；v0.2-design 的桌面回环令牌、IM 发现文件、按群会话取消和仅按 seq 回放不再是本版契约。

## 1. 身份、权限与传输

| 入口 | 认证与权限 | 生命周期与拒绝 |
|---|---|---|
| **桌面** | 隔离 preload 暴露固定 IPC 方法与订阅；Main 按登记的 BrowserWindow、`senderFrame` 为主 frame、打包/开发入口匹配校验。主窗口代表本机所有者，允许管理与执行。 | 不向 renderer/子 frame 注入端口、回环令牌或任意 IPC；导航、重载、关闭撤销原窗口订阅及不透明句柄。被销毁后，主机已受理的轮次继续。 |
| **WebUI** | 仅受信任 HTTPS 入口转发；内部 WebHost 回环监听，禁把未加密 LAN HTTP 暴露为远程入口。远程浏览器只用原生会话 Cookie，WebHost 剥离外部 `X-Swarm-*`、转发标记与 `Authorization`，检查可信入口的完整 scheme/host/port，以及非安全方法的同源 Origin（缺失则核对 Referer，均缺失拒绝），再转发给仅回环可达服务。代理密钥只留主机；后端核验代理身份、会话属于已配置的单一所有者。 | WebUI 代表本人，允许对已授权资源管理、发起、停止、查阅与导入；不得自行授予主机目录或读取任意主机路径。原生 WebUI 旁路与精确 HTTPS 入口配置待 V-03 验证；未通过禁启远程。 |
| **IM ACP** | **API-14 禁用，PEND-01 / V-04 阻塞**。后续仅可信授权渠道的委托发起、查询所属轮次结果和显式停止，不开放组列表、历史、Bot 管理、导入、文件选择或补丁应用。 | 不落地可由同 UID 进程读取的常驻令牌，不接受来自 prompt 的身份。暂无 IM 对数据或执行服务的权限。 |

### 1.1 WebUI 验权、限流和流撤销

- 固定 AionCore `503a8719` 的 `GET /api/auth/user` 即使宿主以 `--local` 启动仍要求原生会话；同一 authenticated-action 限流 **20 次/分钟/用户**，另有 API **60 次/分钟/IP**（`aionui-auth/src/routes.rs:262–273,335–348`、`rate_limit.rs:47–55,169–195`）。不按拓扑、消息、快照的每次读取重复验权。
- 验权由唯一 WebUI 网关负责。以服务端密钥计算的会话凭据摘要为键，合并在途校验，只缓存成功的**只读**租约最多 15 秒，绑定所有者和网关撤销代次；写入/关键控制要求本次请求通过实时原生验权（只合并同凭据的在途请求，不复用读缓存）。SwarmBot 实际校验最多 12 次/滚动 60 秒，全网关共用；其它原生请求也可能占额度，超额用 `429` + `Retry-After`，不刷新会话、不自动重派。原生验权 1 秒到期；仅确认为无/失效会话返回 `401`，身份/来源不符 `403`，原生不可用或超时返回 `503`。
- WebUI 网关观察到 `/logout`、密码变更/重置时，先使当前租约代次失效并关闭所有旧代次 Swarm 流，再转发原生动作；校验发出时捕获撤销代次；原生返回时与写入受理前再次核对，晚到的旧代次成功不得续租或授权。原生失败不把登出标为成功，正在登出的凭据不得复用旧授权；退出之前已经受理的任务仍由主机执行。非本入口引发的会话失效，最长在只读租约到期时阻断（非即时承诺）；同凭据的活跃 SSE 共享租约并可在到期前合并续签；读流不得超过租约发送事件。到期尚未成功续签、确认撤销或认证失效时停止发送并关闭，由客户端背压重连且先取快照；心跳不能延长权限。用原生 token 当前行为、刷新与撤销通道做 V-03；不能达到边界则不启用远程。
- 探针预算：1 个所有者同时桌面 + 至多 2 个活跃 WebUI 页，稳定查验由共享租约控制；当实时写入占满预算，读取仍可在已验证的有效期内服务，过期 fail closed，不与桌面 IPC 抢额度。单 WebUI 每所有者最多 4 条 SSE，禁止后台空轮询工具；淘汰子窗口订阅释放网络与 DB 工作。原生会话权限以 V-03 实测为准，不替换 AionCore 协议。

### 1.2 通用协议

- HTTP 前缀 `/api/swarm`，接口表使用相对路径；桌面 IPC 保持同一请求/响应业务字段，HTTP 状态映射为 `status`。未知字段、类型不符和空值违约一律拒绝；先验权、再按资源归属查作用域，禁止信任调用方提供身份、执行会话 ID、真实路径、权限或合并参数。404 不暴露其他范围内对象存在性。读写按设计 §3.3 及本接口的尺寸/时限分配独立预算，为已认证的停止/撤权请求保留本地通道。若 WebUI 本次实时验权过载或故障，不视为已停止；保留重试指引并提示可使用桌面介入。写端并发超限 `429`，忙库 `503`，不用无界队列。默认请求预算 3s；外部工作异步。
- 失败体 `{ "ok":false, "code":"ERROR_CODE", "error":"脱敏说明", "requestId":"UUID" }`，字段验证可选 `fields: Record<string,string>`；使用 `401/403/404/409/413/422/429/503` 区分无会话、禁止、不可见、状态冲突、尺寸、字段、限流、下游/本地不可用。重试保留幂等键；同键异参 `IDEMPOTENCY_CONFLICT`。`202` 是已经持久受理，不是开始、成功或实际计费证明。
- 所有管理/写入、受保护的导出/诊断、认证/越权/限流拒绝，以及异步受理和执行终态均审计；业务成功与对应审计尽量同事务，审计不可写则不接受新变更。对账/撤销/停止不因审计故障放行执行或阻断进程收割；拒绝不等待不健康存储，限速记录脱敏本地诊断且不得假报审计入库。日志不暴露 Cookie、Authorization、CLI 凭据、原始路径和完整提示词。

## 2. 接口目录（同源 HTTPS / 桌面 IPC，均拟实施）

| ID | 入口；最小有效契约 | 权限 / 边界 |
|---|---|---|
| API-01 | `GET /health` → 平台、宿主/存储状态、能力开关、工作区 CoW 支持；无参，≤2s | 所有者，诊断摘要；不泄露路径或启动秘密；不是任务执行预检替代 |
| API-02 | `GET/POST /groups`；列表 `items` 仅活跃群（最多 200），`workspaceOptions` 返回已授权活跃群的目录选项，只有不透明 `workspaceRef` 和标签；创建 `{name, coordinatorBotId, memberBotIds, workspaceRef?, defaultMultiModelEnabled?}` → `201 {ok, group}` | 所有者；16 KiB；不存在/重复 Bot 或无效目录 `422`，活跃群上限 `409 GROUP_LIMIT`；`imBoundChannel` 暂不可写 |
| API-03 | `GET/PATCH/DELETE /groups/:groupId`；PATCH 同创建字段，缺字段不改、`workspaceRef:null` 解绑，成员给出时整组替换；DELETE 必须 `{confirm:true}` → 软删并解绑 | 所有者；16 KiB；有在途/待对账轮次 `409 GROUP_HAS_OPEN_TURNS`，用户明确停止或收口后重试，不隐式杀进程或删除工作区；软删后详情和列表不可见 |
| API-04 | `GET /groups/:groupId/messages`；`beforeSeq`、`afterSeq`、`seq` 三者互斥；默认最近 50，最多 100，返回 `items,nextCursor,truncated`；`seq` 精确读回单条正文/关联引用 | 所有者；按群索引先过滤再分页；页显示用摘要并标截断，完整内容按需读取；倒序向上翻/正序向后补由客户端按 seq 拼接 |
| API-05 | `POST /groups/:groupId/turns`，见 §3.1 | 所有者；64 KiB；持久受理 202，需另读实际状态 |
| API-06 | `POST /groups/:groupId/turns/:turnId/stop`，空体；`202 {ok,turnId,status:"stopping"}` 或 `200` 已停止/已终态当前状态、无副作用 | 所有者；只取消所指轮次。停止触发不等候整个进程树才开始；超时查同轮次，重复停止不再次递增取消代次 |
| API-07 | `GET /groups/:groupId/events`，SSE 群变更通知，桌面同语义推送，见 §3.2 | 所有者；流可以重连，不能驱动执行重发 |
| API-08 | `POST /tools/:toolName`，见 §3.3 | 所有者；输入 ≤128 KiB；不把 UI 宿主或工具名视为对象授权 |
| API-09 | `GET /ui/manager.html`，受信任的发行版静态抽屉资产，桌面取同版打包资源；无参 | 所有者；禁缓存旧构建资源；iframe 不获得父能力 |
| API-10 | `POST /import/antigravity/preview`，见 §4 | 所有者；只读 |
| API-11 | `POST /import/antigravity/apply` / `GET /import/antigravity/batches/:id`，见 §4 | 所有者；32 KiB、异步应用与批次查询 |
| API-12 | `GET /audit-logs`；`beforeAtMs/beforeId` 成对传入，用 SQLite 二元组键集；默认 50，上限 100 | 所有者；不返回敏感头/路径/完整正文 |
| API-13 | 桌面 preload/主 frame 专用桥、父子 `MessagePort`、资源选择与管理，见 §3.4 | 桌面发起主机授权；WebUI 不访问 Electron IPC |
| API-14 | 原生通道 ACP 桥，见 §5；**禁用** | PEND-01 前无可调用入口 |
| API-15 | `GET /groups/:groupId/turns/:turnId/patches/:patchRef`：查看/下载；`POST …/apply`：`{confirm:true,clientApplyId,expectedSha256}` → 受理合并，状态按 API-17 的 selectedTurn.patchApplies 读回 | 所有者；按群、轮次和对应产物 ID 验权，读流有上限 4 MiB，过大明确提示桌面仅打开受控本地工件，不把系统路径回传渲染端；应用只允许仍存在的合规 `skipMerge`/冲突工件，按冻结工作区和当前安全规则重新预检、排队、复核基线及门禁后写入，不能绕过取消/合并保护；已清理 `410 ARTIFACT_GONE`，同键不同摘要 `409`，已应用同一工件只读原收据，不重复合。持久收据见数据库 DB-04。V-02 前禁止开启应用能力。 |
| API-16 | `POST /groups/:groupId/turns/:turnId/resolve`，`{action:"keep_success"}`；已无活跃运行的 `waiting_user` 可转 `partial` | 所有者；有已确认成果才能保留成功项；并发热替换/取消条件更新只有一个获胜；`OUTCOME_UNKNOWN` 无法用此接口伪造成已知终态 |
| API-17 | `GET /groups/:groupId/snapshot`；协议信封与查询见 §3.2 | 所有者；2s，读取同一 DB 快照 |
| API-18 | `POST /groups/:groupId/read-marker`，`{throughSeq:"42"}` → `{ok,lastReadSeq,revision}` | 所有者；只确认该群已落盘消息，重复/过期请求单调，不重置未读 |

- `group` 至少含 `id,name,workspaceLabel,coordinatorBotId,memberBotIds,defaultMultiModelEnabled,status,lastReadSeq,revision`；路径及句柄映射只留主机，健康状态另查。创建和 PATCH 词法规则见设计 §4.2 与数据库 §2.1；所有内容输出经渲染转义，Markdown 禁执行 HTML/脚本，外链不携带宿主凭据。

## 3. 关键桌面 / WebUI 语义

### 3.1 API-05：群聊受理、点名和对比

- `clientMessageId` 1..128 字符必填，桌面/WebUI 使用 UUID；`text` ≤32768 UTF-16 单元，默认空；文本去首尾空白后为空且无附件时，`422 EMPTY_MESSAGE`。正文长度和 64 KiB JSON 线长均须满足。
- `mentions` 可选，最多 20 个去重 Bot ID；结构化项必须有效、已启用且是本群专职成员，否则返回字段错误。然后合并自由文本命中，详见设计 §4.3；邮箱/作用域包名不算点名。附件可选 `{ref,kind:"file"|"dir"}[]`，最多 10 个，必须是所有者授权的主机引用，服务端重新核对作用域、可读性和身份；不接收裸主机路径。
- `comparison` 可省略，省略就是单模型；群默认只用于 UI 提示。用户显式启用时，必须发送且只发送一个 `comparison:{botId,modelKeys}`，包含该 Bot 的 2..5 项可用且互不重复的模型配置键。单点名时须与唯一目标匹配，多点名时须选被点名成员之一；未点名时须选群主可派工的本群专职成员，群主仍单实例统筹。服务端按受理快照校验，缺选/越界/不可用/无效模型键返回 `422 COMPARISON_TARGET_INVALID` 并保留输入，不替用户选人。
- 未点名轮次须在公开计划中带唯一 `comparisonPlanItemId` 指向该用户选中成员的一项任务；服务端在任何子任务启动前验清目标与计划项。无合法计划且群主结束或超时，轮次进 `waiting_user/COMPARISON_PLAN_MISSING`；不会降级为普通派工或替换比较对象。仅该项以同一冻结任务和不同模型展开；其它成员及该 Bot 的其它计划项均保持单模型，不与同 Bot 的比较项跨不同任务并发异模型。所有可写比较分支 `skipMerge`，质量对比不直接合回。
- 服务端确定 `source` 和 `actorId`，客户端不得传入。按 [DB-01](database.md#db-01-受理与执行收据对应-api-050608) 同事务受理、查重、冻结及记录。首次与合法重投使用同一响应结构（`deduplicated` 和当时的 `status` 可不同）。相同幂等键读回在重新验证资源句柄是否过期、当前群设置和当前 CLI 健康之前完成（仍先验当前调用者及持久归属）。接收、客户端灰态气泡和服务端用户消息按同一 `clientMessageId` 对账，受理后预检拒绝保留原消息和可读草稿。

请求例（仅协议示例）：

```json
{"clientMessageId":"8f21e6c0-4a1d-4d2c-9a0b-3e8a1b5c9f10","text":"汇总这轮调研笔记"}
```

首次响应（202）：

```json
{"ok":true,"deduplicated":false,"turn":{"id":"10102efe-8e03-4f5f-a4c8-3520e558c25f","groupId":"67fad055-dd2b-4803-952a-d7b41e8478a2","status":"pending","triggerMode":"coordinator","userMessageSeq":"42"}}
```

合法会话同键异参（409）：

```json
{"ok":false,"code":"IDEMPOTENCY_CONFLICT","error":"该请求编号已用于不同的消息。","requestId":"80d50b21-d261-48fb-b3ad-4d59617d9b18"}
```

### 3.2 API-04/07/17/18：只读增量通知 + 权威快照

- API-07 订阅注册后读取当前群版本，再立即发送 `event: dirty`、`id: <revision>`、`data: {"revision":"…"}`；这是**水位通知**，不是消息正文或状态事件日志。提交之后通知，按 250ms 合并，只保留最大版本，心跳 15s。订阅建立、断开后重连和进程重启**始终**读 API-17；`Last-Event-ID` 只供诊断，不用它跳过任何状态。若服务通知队列失效则断流，客户端重连获取快照；活跃页面的 4s 内兜底拉取只在流不可用时做，按重连/限流退避，不触发验权风暴。
- API-17 查询：`turnId?`（当前选中轮次）、`watchSeqs?`（已显示的旧卡片，逗号分隔十进制 seq，最多 100、只限本群，固定 URI 总长 ≤4 KiB）、`limit?`（最近消息默认 50、≤100）。返回 `{ok,revision,lastReadSeq,latestSeq,group,activeTurns,recentTurns,selectedTurn,recentMessages,watchedMessages}`；最近轮次最多 20，未收口轮次受准入上限约束（见设计 §3），所有卡片只返回有界摘要，完整消息走 API-04。已知轮次状态与所有根锚点按权限和容量返回（选中轮次包含用户补丁应用操作及其状态，超出则按时间排序返回最近 20 条并标截断），已 GC 标记仍可追溯。未指定轮次时 `selectedTurn:null`。群删除返回 404 并清除当前群选择。
- 先订阅、再取快照；快照响应只采纳当前群且版本不低于已应用值。若期间收到更高版本，合并重查。按 `seq` 做 DOM 键并原地更新，旧卡片也会随快照恢复；不清画布、不重发任务。用户手动上翻不强制回底；显示到的最新消息才上报 API-18 读标记。桌面/WebUI 跨端展示相同版本/状态，IM 后续按自身可信委托收件。

### 3.3 API-08：按作用域解释工具，不透传

- **群内只读**：`get_bot_runs`、`bots_run_history`、`bots_run_events`，请求须带 `groupId` 及可选该群 `turnId/runId`，先按 DB 归属构造范围再分页，禁用全库回退或以 project/cwd 代替 group。单次最多 100 条；长轮询由 API-07 代替，读取详细输出/产物按专门 scope。默认无历史记录时只显示群成员阵容。
- **群内写入**：`hot_swap_slot`、`bots_retry_run` 统一成目标 `{groupId,turnId,runId,slotId,expectedSlotEpoch,newBotId?,revisedTask?}` 的单槽恢复；没有可信归属/收据、运行已被 GC、期望代次不符、正在或已停止时拒绝。仅同轮已公开计划范围内或允许的冻结备援，权限同级或降级；比较分支禁止替换为其它 Bot 或模型，只能在同一冻结 Bot、模型和任务范围重跑，改选需用户另发新轮次。保存原兄弟结果，仅追加换代记录。状态 API-17 可见；取消 `cancel_bot_run/bots_cancel_run` 只允许该组该轮次的明确槽位，根级控制走 API-06；拒绝 `all:true`、`cwdOverride`、客户端 `projectId` 与直接覆盖写策略。节点控制与轮次停止共享同一围栏。
- **所有者管理面**：`list_bots/bots_list,bots_create,bots_update,bots_delete,bots_check_health,bots_run_history,bots_agent_options,bots_set_locale,bots_set_all_enabled,bots_update_settings,bots_diagnose,open_bot_manager`。全局历史/诊断使用独立管理视图的管理操作类型，不对抽屉端口开放；调用为群范围时缺少 groupId 直接拒绝，不能回退成全局管理查询。健康检查明确 CLI 路径/登录/能力的可验证状态，不能确认登录态显示未知，不能伪报或静默回退；长检查最长 30s、限并发；GC 只在管理面明确触发。`bots_test_dispatch` 不允许裸调用：必须有群与适用工作区、显式确认，并走 API-05 相同准入、审计和取消逻辑。禁止自更新/插件开关工具和设置透传，独立总开关与并发/保留只改独立状态；禁止未知工具。
- 所有 CLI/工作区输入走解析、快照、当前撤销与执行边界，不能把工具的默认权限当安全控制。任何无法证明封闭的共享运行入口保持关闭并报 `EXECUTION_GUARD_UNAVAILABLE`。

### 3.4 API-09/13：桌面桥、抽屉与本机资源

- preload 只提供固定操作 `invoke(action,payload)`、`subscribeGroup`、`chooseWorkspace/chooseAttachment/chooseImportFile`；Main 按窗口及动作校验，选择器由本机所有者确认并以不透明句柄返回，真实路径/身份只留主机。工作区授权由桌面选择并绑定到群；WebUI 只能选择已授权项，绝不能接受任意主机路径。附件按当前 workspace 范围打开，拒绝别名越界。暂存选择句柄在解绑时撤销；API-05 受理后存持久引用及真实对象身份，导航/重启不作废已受理授权。附件为引用而非文件副本，重开时路径或对象身份变化就拒绝，不替换成新文件。Browser 不能访问桌面文件选择；用户在 WebUI 选择合规导出文件时仅上传所选 JSON 字节进行只读预览，不接受远程指定的宿主路径。
- 两端抽屉均由父页加载发行版静态资产；`iframe sandbox="allow-scripts"` 不给 `allow-same-origin` 或导航/弹窗；静态 HTML 内嵌 CSP（发行版脚本哈希、限制资源、无网络等），不依赖 fetched Blob 的响应头。父页仅向持有的直接 frame 传一次专用 MessagePort；子页绑定唯一父窗口初始化。只处理版本化、严格验证的工具消息和 `swarm_focus {rootRunId,runId}`、`swarm_locate_message {rootRunId,runId}`，父端绑定当前群且不相信子页自报作用域。切群/卸载/导航关闭端口和在途请求；不把父身份或凭据传入 frame。V-01 证实目标版本之前不启用抽屉。

## 4. API-10/11：只读导入

- API-10 接受空体（原插件默认源），或本机 chooser 的 `sourceRef`，或 WebUI 用户选取的 `application/json` 文件上传；三种不混传。原文件只以只读、拒绝跟随最终软链的方式打开，使用打开的文件描述符验证普通文件、身份与读取长度，路径/身份失配不应用；拒绝悬空或最终符号链接、非普通文件、超 2 MiB 或 500 条、非法顶级 JSON。主机自选文件仍校验路径身份；两阶段源名称和哈希固定。不存在时返回 `{ok:true,found:false}`，不报宿主绝对路径。不读取原插件 `settings.json`，不调用原 BotStore。
- 预览逐条验证 BotConfig，合法列表只返回 `id,name,agent,permissionMode` 及配置敏感动作的提示，不返回凭据、原始 CLI 参数或全文；源中重复合法 ID 仅保留原顺序中首个合法项供选择，后项与损坏项分别列原因；已配置目标 ID 仍以独立应用现存项为准。合法候选返回不可预测的 `previewId,sourceSha256`，绑定所有者和源，有效 10 分钟。WebUI 临时保存用户选中的字节在独立应用内存并限制每人 2 个预览，超时或登出释放。
- API-11 `{clientImportId,previewId,expectedSourceSha256,selectedBotIds?}`；`selectedBotIds` 缺省表示当时列出的全部合法候选，`[]` 明确不导入。新受理前校验源哈希与目标冲突，目标相同 botId 永远跳过；源已变化 `409 SOURCE_CHANGED`，提示重新预览。对同批请求先查 DB，已成功返回保存结果，即使预览已过期；未写入批次的显式重试若需新预览，仍须相同源内容和选择，不能挪用批次。应用可能返回 202 批次标识，并用 GET 查 `prepared/applied/not_applied/unknown` 及计数（只在 applied 报成功）。中断不靠碰巧存在 Bot 判定，见 [DB-03](database.md#db-03-导入的跨存储提交对应-api-1011)。
- 原插件零写、独立应用目标先校验真实目录并锁定写入口；审计归属批次、脱敏错误，不泄露任何源或目标目录。对导入的自定义命令/参数，仅保存为独立配置，不代表授权执行；后续运行仍须通过本机运行策略与 V-02 的执行围栏。

## 5. API-14：原生渠道桥受阻契约

AionCore 固定版 `aionui-channel/src/message_service.rs:54–81` 将渠道输入转换成文本请求，渠道原始消息 ID 没被携带；`aionui-ai-agent/src/manager/acp/agent_session_flow.rs:40–43,329–355` 创建会话和发起 ACP prompt 的已核实路径没有把可信渠道身份/原始消息 ID传给桥。不能用 `sessionId+正文哈希` 区分同文两次和同一消息重投。原有十分钟空闲扫描存在，不等于发 20 秒 `session/update` 就能刷新它。**不承诺默认群绑定、去重、保活或取消语义已可复用。**

保留 Custom ACP 注册方向作为受控探针，不部署、不发真实消息、不写绑定配置。若找到不改 AionCore 的可信传递路径，至少锁定委托身份、稳定投递 ID、绑定群、终态通知/失败回推、断链与显式取消的区分、桥接到宿主的能力传递；另测一次重投与两条同文独立指令。若无路径，PEND-01 请用户取舍，不降低鉴权或幂等验收。网络断开不能自动取消主机轮次。

## 6. 共享运行时扩展与兼容边界

拟扩展仅对 SwarmBot 注入的可信 `executionScope` 生效（轮次、根派发、代次、冻结配置/工作区/能力、允许成员和公开计划）。未注入的 Antigravity 路径保持既有行为，不向原目录写入。覆盖入口：直接单/多模型、Peer MCP 和 standalone CLI、自动备援、手动热替换、重试/取消、守护进程 spawn/merge、旁路适配器。不能以 HTTP 守卫代替内部约束。执行收据查读和取消与合并围栏是**拟扩展**，非上游已有强保证。IPC 与 `nodeExecSpec` 区分内部脚本和外部 CLI；对 SwarmBot 外部子进程剥离宿主变量、跨 Provider 凭据并施行 OS 级工作区和宿主目录隔离，详 [项目注意事项 §3](project-notes.md#3-隔离与运行红线)。

## 7. Iced 群聊执行链（Iced 窗口与私有 UDS 离线切片已实现）

本节对应 [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md) 的本机只读切片。**当前实现状态（2026-12-12 本地未提交）**：已在 `src/{protocol,runtime,storage}.rs` 落地私有 Unix socket `v=1` 执行进程（`swarmbot daemon`）及 `ListGroups`、`CreateGroup`、`SubmitTurn`（API-05）、`StopTurn`（API-06）、`ReadSnapshot`（API-17）与受限空体 `Shutdown`（在途任务活跃时返 `BUSY`）；仅支持显式 `--allow-offline-stub` 的离线替身，**真实 CLI 与自定义命令硬性关闭（`EXECUTION_GUARD_UNAVAILABLE`）**。`API-04` 分页、`API-07` `Dirty` 推送、`API-18` `MarkRead`、群主公开计划 JSON 编排仍为待实施契约；已接入最小 Iced 窗口；不注册 HTTP、远程或供子进程访问的宿主桥。

### 7.1 本机命令与查询

- 私有 Unix socket 固定同版本 `v=1`（`runtime.sock`，目录 `0700`、socket `0600`、`FD_CLOEXEC`、`getpeereid` 校验同 UID、单连接 5s 读写超时与 64 并发上限）；请求为 `u32be 长度 + UTF-8 JSON {v,requestId,op,body}`。先验长度再解码，64 KiB 请求、512 KiB 响应上限（超限返回 `RESPONSE_TOO_LARGE` 而非静默断连），顶层与操作体均 `deny_unknown_fields`（零测试后门字段）。ID 为 UUID 字符串，`userMessageSeq`/`revision`/`lastReadSeq`/`latestSeq` 为十进制字符串。
- `ListGroups` 仅接受 `body: {}`，返回 `{ok:true,items:GroupView[],bots:BotSummaryView[]}`。按更新时间、ID 倒序取活跃群（上限 200），`memberBotIds` 为有序专职成员。Bot 摘要只含 `id/name/agent/enabled/executableOfflineStub`；最后一项只表示配置为启用的无自定义命令离线替身，不授予运行权限。无库或缺配置时对应列表为空；损坏配置、软链或多余请求字段返回错误。只读路径见数据库 §7。
- `swarmbot-ui` 只在 `DAEMON_UNAVAILABLE` 时对查询回退本机只读库；空态/读历史不拉起守护进程。点连接或写操作才按需启动同目录的 `swarmbot daemon`。发送仅由按钮触发；按群锁定在途发送，切走再切回也不能重复提交，其他群仍可发送。成功或失败回执只解除来源群的锁，不影响其他群的草稿、提示、选中轮或重试键。同群同稿可重试失败沿用 `clientMessageId`，成功、冲突、改稿或切群换键。切群/切轮以视图代次过滤旧快照，按数字比较版本和消息序号；停止只传所选群、轮 ID，不因确认收到请求便宣称已停。
- 已实现 `CreateGroup`（沿用 API-02 / DB §2.1：群名 trim 后 1..80 UTF-16、1 群主 + 1..20 不重复专职成员、活跃群 ≤200、依据独立数据根 `bots.json` 验活且禁 `workspaceRef`）供本机群初始化；不读原插件目录。
- 已实现 API-05 `SubmitTurn{groupId,clientMessageId,text,mentions?,attachments?,comparison?}`：文本 ≤32768 UTF-16、trim 非空（否则 `EMPTY_MESSAGE`），最多 20 点名去重；忽略邮箱（`a@b.com`）、裸域名（`@member-1.com`）与作用域包名（`@scope/pkg`），同名歧义报 `AMBIGUOUS_MENTION`。任何非空 `attachments` 或非 `null` `comparison` 返回 `CAPABILITY_NOT_ENABLED`；真实 CLI 或自定义命令返回 `EXECUTION_GUARD_UNAVAILABLE` 并写拒绝审计。按 `(group_id,actor_id,client_message_id)` + `request_sha256` 先于可变配置做幂等查重（重投返回当前状态 `deduplicated:true`，同键异参 `IDEMPOTENCY_CONFLICT`）。回 `{ok,accepted,deduplicated,turnId,status,triggerMode,userMessageSeq,revision}`。
- 已实现 API-06 `StopTurn{groupId,turnId}`：按 `(groupId, turnId)` 联查，跨群或不存在返回 `NOT_FOUND` 且写拒绝审计、零副作用；单次短事务原子写入 `stopping`、`stop_id`、`cancel_epoch+1`、撤销确定未跨门 `queued` 派发并立即返回 `{ok,turnId,status,stopId,cancelEpoch,revision}`；重复停止保持同 `stopId`/代次；已正常终态返回原终态及 `stopId:null`。写库失败且内存已有已验归属句柄时，阻断新许可并尽力通知停止后返回 `STOP_OUTCOME_UNKNOWN`。
- 已实现 API-17 `ReadSnapshot{groupId,turnId?,watchSeqs?,limit?}`：在独立只读事务（`SQLITE_OPEN_READ_ONLY` + `query_only=ON`）返回版本、群信息、活跃/近 20 轮、选中轮的 `dispatches`/`runs`/`terminalReceipt`/`drainReceipt`、有界摘要消息（单条摘要 ≤1024 UTF-16；若多字节正文或大量活跃轮次导致总快照超 512 KiB，由帧层显式返回 `RESPONSE_TOO_LARGE` 而非静默断连）及批量 `watchSeqs`（零 N+1）。窗口从当前群已加载的消息中按数字 `seq` 从新到旧优先选 `progress`，不足 100 条再用最新其他消息补齐，去重后按数字升序发送，最多 100 条。`watchedMessages` 与 `recentMessages` 按 `seq` 原地合并。`API-04`、`API-07`、`API-18` 保留待实施。

### 7.2 群主计划与运行回执形状

- 群主阶段从完整而已终结的 ACP 答复只解析一个 JSON 对象，不从原始日志、思考、Markdown 围栏或 provider `plan` 帧提取执行许可。两种版本化形状：`{v:1,kind:"direct_answer",text}` 或 `{v:1,kind:"assign",items:[{itemId,botId,summary,task}]}`。直答非空、正常消息长度；计划 1..20 项、全答复 ≤64 KiB UTF-8；itemId 1..64 ASCII 标识且本轮唯一，botId 为冻结并仍获准的专职成员，summary 1..1500 UTF-16，task 非空且单项 ≤8 KiB UTF-8。拒绝同一 Bot 同任务重复项、任何额外提权或命令字段；不同任务可派同一 Bot，仍受并发约束。群流里的 @ 名称由域按已验成员渲染。
- 内部 `RunUpdate{v,executionId,dispatchId,runId,attemptEpoch,sourceSeq,kind,payload}`。身份和单运行递增序号（从 1）由可信转换方附加，忽略旧会话 replay。kind 限 progress/message/diagnostic；重复不再应用，遇序号缺口先等有界重排或查权威进度，无法恢复显式标记缺失。只有进度缺失但权威终态与退出证据齐全时，可显示最终结果并注明部分进度不可读；缺终态或出清证明时仍待核实。过期尝试不得改用户卡片。
- `RunReceipt{v,executionId,dispatchId,runId,attemptEpoch,status,reasonCode,exitCode,finishedAtMs,summary?,outputRef?}`：status 限 completed/failed/cancelled，exitCode 可 null（不是成功证明）。最终摘要替换同一进度卡，不把相同流片段和最终回执各显示一遍。超长输出显示截断；确实保存的脱敏输出按授权引用有界读取。取消造成的 ACP 错误保留诊断，不能更改终态，不按英文报错猜分类。
- `DrainReceipt{v,executionId,runId,attemptEpoch,stopId?,verdict,observedAtMs,ownerBootId}`，verdict 为 never_started 或 tree_exited，由可信进程所有者核对闸门、进程身份、回收及管道后发布；stopId 适用时必须相符。不能证实则没有成功收据，原轮待对账。旧运行的出清证明按原尝试和当前 stopId 专门核对，不能用任意 ACP JSON 冒充。
