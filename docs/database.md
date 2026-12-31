# SwarmBot 数据库与本地存储契约

## 版本迭代记录

| 文档版本/任务标识 | 北京时间 | 新增/修改/废止摘要 | 影响的表/章节 | 原因及需求/决定来源 | 适用代码版本/快照与环境 | 验证证据或未验缺口 |
|---|---|---|---|---|---|---|
| v0.1-design | 2026-12-11 11:17 +08:00 | 首次建立待实施数据库与本地存储契约基线：登记既有 `AionCore` / `ZeroGrok` 外部库只读基线，新增 `swarm.db` 6 张拟建表（严格零外键）、定稿 `P-02` 工程容量参数、高频 SQL 索引与事务边界 | 全文（1～3 节，拟新增 `swarm_groups`、`swarm_group_members`、`swarm_group_turns`、`swarm_group_messages`、`swarm_audit_logs`、`swarm_import_logs`） | 需求 [20261211-1029-swarmbot-详细需求文档.md](../.talking-us/20261211-1029-swarmbot-详细需求文档.md) (`v1.0`) `D-03a`/`D-04`/`D-05`/`I-01`/`P-02` 与设计 [20261211-1117-swarmbot-开发设计文档.md](../.talking-us/20261211-1117-swarmbot-开发设计文档.md) (`v1.0-draft`) | `ZeroGrok` v0.1.6；`AionUi` `e108b6b5`；`AionCore` `503a8719`；macOS APFS | **现状为新项目待实施基线**：全部 DDL 与索引尚未建表执行，`EXPLAIN QUERY PLAN` 标待实施后实测 |
| v0.2-design | 2026-12-11 11:30 +08:00 | 按独立设计评审补全 §2.1 & §2.3～§2.7 完整 8 列字段字典与实体元信息、新增部分索引 `idx_turns_active_status` 消除 `Q3` 全表扫描、调整 `idx_audit_at` 为 `(at_ms DESC, id DESC)` 游标联合索引、明确驱动采用 `AionUi` 已有 `better-sqlite3`（`^12.4.1`）及已 GC `.patch`/`run_id` 容错边界 | §2.1, §2.3～§2.7, §3.1, §3.2 | 独立设计评审意见 #5, #6, #7 及设计 `v1.0` | 同上 | 全部待实施建表与 `CASE-15` 实测 |
| v0.3-design | 2026-12-11 11:48 +08:00 | 定稿轮次身份、根派发及运行归属、快照、取消代次、群修订号与导入对账；修复键集分页、非空主键与活跃渠道唯一性 | §1–§6；十张拟建表 | [需求 v1.0](../.talking-us/20261211-1029-swarmbot-详细需求文档.md)、[设计 v1.1](../.talking-us/20261211-1148-swarmbot-开发设计文档.md)；审核 P1-01/04/06/07/08/10 | SwarmBot 尚无实现；macOS arm64/APFS 目标，探针 SQLite 3.53.3 | 空内存库定向 DDL/查询计划；目标驱动、真实容量与恢复探针另见回归清单 |
| v0.4-design | 2026-12-11 12:15 +08:00 | 同步用户单 Bot 比较：冻结比较目标/模型与唯一计划项，沿用现有 DDL 和幂等键 | DB-01、DB-02；无 DDL 差异 | 用户确认 PEND-02、设计 v1.1、API v0.4-design | 目标契约，尚未编码 | 静态核对；根/子分支收据待 V-02 |
| v0.5-design | 2026-12-11 14:31 +08:00 | 追加 Iced 单写入者、轮次派发许可/出清、重启与查询规格 | DB-01/02；§7 | [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md) | 拟用 Rust SQLite；无产品现库或已运行迁移 | 拟议结构，启动围栏、文件耐久与真实负载待 V-05 |
| v0.6-v05-impl | 2026-12-11 16:08 +08:00 | 落地 `rusqlite 0.35.0`（bundled SQLite `3.49.1`）真实 `swarm.db` 迁移 v1（10 表零外键、WAL、`synchronous=FULL`）、单事务重启对账、活态未知收敛与实时撤权复核，实跑 Q1–Q5 与内部查询 `EXPLAIN` | DB-01/02；§6、§7 | 用户授权最小 Rust 实现并接入 V-05 六项场景 | 本地未提交 `swarmbot v0.1.0`（Rust 1.97.1、macOS 27.0.1 arm64/APFS） | 真实文件库 10 表/20 索引/0 外键、Q1–Q5 及快照/对账/停止索引计划、`v05_contracts` 7/7 与 `verified-4` 6 场景重启恢复均在隔离目录通过；生产数据目录未建库，CASE-33 10 万行容量与断电耐久待验 |
| v0.7-iced-ui-slice | 2026-12-12 18:18 +08:00 | 群列表与成员批读；没有迁移或新表 | §7 | 用户要求最小 Iced 群聊接入离线 UDS | 本机未提交，macOS 27.0.1 arm64、Rust 1.97.1、Iced 0.14.0 | 文件库查询计划命中群索引与成员主键；重启前后业务数据一致 |
| v0.8.0-desktop-offline | 2026-12-12 20:04 +08:00 | 记录现行离线交付及受限项 | 8. 节 | 完整需求 1238、Iced 1431 | Apple Silicon / APFS | 见 desktop-product 验收清单 |
| live-execution | 2026-12-12 22:46 +08:00 | 真实执行账本与恢复证据 | 9. 节 | 用户本轮授权、1238 / 1431 | 0.8.0 本地增量，macOS / APFS | 见 live-execution 验收记录 |
| live-40 | 2026-12-13 08:41 +08:00 | 按运行标识回读模型、保留失败槽证据 | §9 | 本轮授权、AC-04～10 | 0.8.0 / Apple Silicon / APFS | reg40、iso40、labelReview40；见 live-execution 记录 |
| v1.2-design.1 | 2026-12-13 10:53 +08:00 | 检索、发布证据、拟 v4 和恢复（待实施） | §10 · DB-05～08 | [需求 v1.2 · 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[本版设计](../.talking-us/20261213-1053-swarmbot-开发设计文档.md) | 0.8.0 / live-40 · macOS arm64 | 仅空库 DDL 与计划验证，未迁移 |
| v1.2-design.2 | 2026-12-13 11:18 +08:00 | 把游标改为实际消费行，区分确认代次、发布许可与运行策略；拟 v4 未落库 | §10 · DB-05～08 | [需求 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[独立评审修订](../.talking-us/20261213-1118-swarmbot-开发设计文档.md) | live-40 / macOS 27.0.1 arm64 | S-06 只读、同引擎空库及计划；容量与故障恢复待验 |
| v1.3-design.1 | 2026-12-13 14:10 +08:00 | 新增 DB-09～12、拟 v5；保留原 v1～v3 与拟 v4 顺序 | §11 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md) D-13～15 · [完整开发设计](../.talking-us/20261213-1410-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / SwarmBot 0.8.0 + live-40 源码，macOS arm64 | 仅结构与查询机制核对；未迁业务库 |
| v1.3-design.2 | 2026-12-13 14:42 +08:00 | 统一分支与派发、直派、交接、根取消和索引 | §11 · DB-09～12 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[独立复审修订](../.talking-us/20261213-1442-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / S 05ba3ff6，macOS | 仅候选 DDL 机制检查 |
| v1.3-design.3 | 2026-12-13 14:58 +08:00 | 落定全阶段槽键、代数与直派原件核验 | §11 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[复核 §13.1](../.talking-us/20261213-1458-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 独立回执逐项对源，未实施 |
| v1.4-design.1 | 2026-12-13 16:24 +08:00 | DB-07 取消；拟 v4 只增补丁确认列，v5 不依赖技能字段 | D-16 · REQ-10/11 | [需求 v1.4](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 用户确认，文档修订，产品未实施 |
| v1.5-design.1 | 2026-12-14 09:31 +08:00 | 随 D-17 从 `swarm_settings.prefs_json` 移除默认 `ego-browser` 资源状态字段 | D-17 · REQ-10 | [需求 v1.5](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | 同上 | 用户确认，进入第 1 期实施 |
| Fusion-Unified | 2026-12-13 20:40 +08:00 | 本地项目与会话 | §12 | 用户纠正原生功能归属 | macOS arm64 · 6744099b 增量 | 37 项测试、解压真窗；非全量验收 |
| mira-sessions-bots-20261229 | 2026-12-29 14:11 +08:00 | 复用 v5 会话、Bot 与回执记录 | §13 | 会话、Bot 与终端补图确认 | macOS arm64 · [源码快照](../.closed-loop/tasks/mira-sessions-bots-20261229/source-ready.sha256) | [逐项实测](../.closed-loop/tasks/mira-sessions-bots-20261229/test-report.md) · 只读核对既有记录，未新建或保存直连 Bot |
| mira-trace-20261229 | 2026-12-29 15:20 +08:00 | 执行观测与持久化 | §14 | 三张会话截图与确认稿 | 本地 macOS arm64 | [定向验收](../.closed-loop/tasks/mira-trace-20261229/test-report.md) |
| group-chat-v3-phase3 | 2026-12-30 12:41 +08:00 | 群聊路由与阶段补丁 | §15 | 已确认的群聊 v3 Phase 3 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase3/test-cases-report.md) |
| group-chat-v3-phase4 | 2026-12-30 13:39 +08:00 | 群聊游标与附件引用 | §16 | 已确认的群聊 v3 Phase 4 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase4/test-cases-report.md) |
| group-chat-v4-phase1 | 2026-12-30 14:54 +08:00 | 原生会话确认和用量归属 | §17 | 已确认的 v4 Phase 1 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase1/test-cases-report.md) |
| group-chat-v4-phase2 | 2026-12-30 15:40 +08:00 | 上下文开关与线程换新记录 | §18 | 已确认的 v4 Phase 2 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase2/test-cases-report.md) |
| group-chat-v4-phase3 | 2026-12-30 16:22 +08:00 | 任务身份、依赖与整轮结算 | §19 | 已确认的 v4 Phase 3 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase3/test-cases-report.md) |
| group-chat-v4-phase4 | 2026-12-30 17:12 +08:00 | 分级执行与最终回执 | §20 | 已确认的 v4 Phase 4 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase4/test-cases-report.md) |
| group-chat-v4-phase5 | 2026-12-30 18:18 +08:00 | 收据来源及完成判定 | §21 | v4 Phase 5 和 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase5/test-cases-report.md) |
| group-chat-v5-phase1 | 2026-12-30 19:45 +08:00 | 诊断事件边界与范围读回 | §22 | 已确认的 v5 Phase 1 与 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase1/test-cases-report.md) |
| group-chat-v5-phase2 | 2026-12-31 10:25 +08:00 | 冻结验收规格落盘与扩展收据复用键 | §23 | 已确认的 v5 Phase 2 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase2/test-cases-report.md) |
| group-chat-v5-phase3 | 2026-12-31 11:00 +08:00 | 轻量开放编码双响应计量合并与回退兼容 | §24 | 已确认的 v5 Phase 3 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase3/test-cases-report.md) |
| group-chat-v5-phase4 | 2026-12-31 12:10 +08:00 | 证据缓存遥测投影、消息内容哈希失效与检查点确认记录 | §25 | 已确认的 v5 Phase 4 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase4/test-cases-report.md) |
| group-chat-v5-phase5 | 2026-12-31 14:40 +08:00 | 预算遥测投影与轮次前置止损对账 | §26 | 已确认的 v5 Phase 5 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase5/test-cases-report.md) |

## 26 预算遥测投影与轮次前置止损对账 · 2026-12-31

沿用既有 v5 SQLite 表结构，不新增表、列、索引或外键约束。`telemetry.budgetV5`（与 `traceV5.budgetV5`）仅白名单投影 8 个纯数值/固定枚举字段（`tier`/`chosenStrategy`/`designBudgetTokens`/`estimatedInputTokens`/`estimatedTotalTokens`/`nativeEstimatedTokens`/`expectedToolCalls`/`upgradeBlocked`），任一字段缺失或越界则整块丢弃；触发 `needRead`/`repair` 双次调用合并时，`merge_two_light_replies` 累加 `estimatedInputTokens` 与 `estimatedTotalTokens` 并保持 8 字段结构。

`turn_budget_already_exhausted` 通过 `ledger::check_turn_usage(conn, turn_id, None, Some(u64::MAX))` 对 `swarm_turn_runs` + `swarm_events(kind='finished')` + `swarm_group_messages.routingUsage` 实时对账：存在 `partial: true` 或缺失 `totalTokens` 的已结束运行行即 fail-closed 报错；`used > 0 && used >= limit` 时前置阻断后续任务派发；`used == 0` 且无异常行时保留首呼回执门禁语义。`needRead`/`repair` 二次调用前实时重查 `ledger::check_turn_usage` 防止并发兄弟落账绕过上限。`executionV5=false` 下历史记录与重开读回不补造 `budgetV5`、`evidenceV5` 或 `traceV5`。

## 25 证据缓存遥测投影、消息内容哈希失效与检查点确认记录 · 2026-12-31

沿用既有 v5 SQLite 表结构，不新增表、列、索引或外键约束。`EvidenceCache` 仅驻留守护进程内存 `Paths.evidence`（上限 256 项 / 8 MiB），`file_stamps` 仅存 `(FileStamp, sha256)` 不存冗余正文副本，写入与 `stamp_key→sha_key` 晋升在单把锁内完成且经读后时间戳复核；`peer.rs` 群消息缓存版本摘要改用 BLAKE3 长度前缀哈希 `seq/content_md/merge_status/patch_ref/attachments_json`，确保原地 `UPDATE` 立即失效。

`telemetry.evidenceV5`（与 `traceV5.evidenceV5`）仅白名单投影 6 个非负整数计数器（`logicalRequests`/`physicalReads`/`cacheHits`/`coalescedWaits`/`crossPermissionDenied`/`promptDedupedBlocks`），不写入路径或正文；`needRead` 二次调用失败或双次仍返回 `needRead` 时同步留存 `evidenceV5` 并将双次帧置 `ok=false` / `partial=true`。`swarm_host_sessions`（`owner='native-v4'`）检查点 JSON 增加向后兼容字段 `acked_evidence`（`#[serde(default)]`，旧记录自动为空），仅对未截断且实际写入提示的附件/文件记录确认摘要。`executionV5=false` 下历史记录与重开读回不补造 `evidenceV5` 或 `traceV5`。

## 24 轻量开放编码双响应计量合并与回退兼容 · 2026-12-31

沿用既有 v5 SQLite 表结构，不新增表、列、索引或外键约束。槽身份 `swarm_slots.policy_json.assignment` 在选中 v5 开放式结构化提案时追加 `"openControlledV5": true`（v4 `ExactSha` 保持仅 `"controlled": true`，不改变既有任务身份哈希）。当轮单写手预检通过缓存仅驻留内存 `Turn.preverified`（绑定 `gate_id`、候选 `code` SHA-256、`protectedDigest`、`boundaryDigest` 与 `env`），轮末 `verified_policy` 命中后仍执行 `fresh` 复核并写入标准 `宿主验证` 通过收据（`reusedFrom: null`），跨轮收据复用继续按 §23 键规则生效。

触发 1 次最小错误反馈修复时，`merge_two_light_replies` 将两次轻量调用精确合并为单条运行终态记录落盘至 `swarm_events`（`kind='finished'`）与群进度消息 `telemetry_json`：`steps = {"value": 2, "unit": "call"}`、`usage` 6 维字段（输入、输出、总 Token、读/写缓存、推理）逐项相加、`traceV5.responses` 按单调 `atMs` 合并两条响应（任一响应残缺、未出清或二次失败均置 `partial=true`）。无论二次校验通过或最终 `GATE_FAILED` 阻断合回，两次真实模型消耗均 100% 留账；`executionV5=false` 下历史记录与 `completed_work` 复用键保持无损兼容。

## 23 冻结验收规格落盘与扩展收据复用键 · 2026-12-31

沿用既有 v5 SQLite 表结构，不新增表、列或外键约束。开启 `executionV5` 时，宿主在轮次创建事务中将冻结的 `acceptance` JSON 写入群轮次 `swarm_group_turns.config_snapshot_json.acceptance` 与单人轮次 `swarm_direct_turns.config_json.acceptance`，记录 `requiresMutation`、`authorizedPaths`（含适用基线 SHA-256）、`authorizedSkipCounts`、`protectedFiles`（枚举磁盘真实测试目录并按 `(dev, ino)` 去重）、`symbolRules`、可选 `swiftBoundary`、`criteria`（`P0`–`P3` 来源与路径）及 `p4Note`。换代重试（`ReplaceRun`）与无暂存层 `peer_call` 直接读取原轮冻结 `acceptance` 校验，防止通过 `PatchOnly` 或子运行写穿绕过。

跨轮已完成任务去重（`completed_work`）以 `json_remove(config_snapshot_json, '$.reused', '$.executionV5', '$.acceptance')` 比对配置快照，保持 `executionV5` 开关切换前后的任务复用兼容。验证收据沿用 `swarm_group_messages.telemetry_json.verification`：既有 `swift-parse` / `swift-parse-library` 保持原 9 元组收据键跨开关复用；v5 扩展验证器收据键绑定群 ID、会话/目录绑定/授权代次、排序去重写范围与禁改规则、Token 上限、`gate_id`、基础参数、规范化输入版本 SHA-256、`protectedFiles` 摘要与受核工具链身份，并按需校验 `boundaryDigest`（含 `P3` 临时边界测试的强收据可被同版本无 `P3` 纯验证轮复用，无 `P3` 弱收据不可反向覆盖强边界要求；前次失败、取消、失效、未知或显式重跑/独立审查一律不复用）。`!executionV4 && executionV5` 暂存层在轮末门禁拦截时同步将空改/违规写者运行与群轮次结算为 `failed` 并写入 `宿主验证` 错误消息，避免残留 `completed` 或误标 `partial`。

## 22 诊断事件边界与范围读回 · 2026-12-30

沿用 v5 既有 SQLite 表结构，不新增表、列、索引或外键。`swarm_settings.prefs_json.executionV5`、群轮次 `swarm_group_turns.config_snapshot_json.executionV5` 与单人轮次 `swarm_direct_turns.config_json.executionV5` 统一以 `json_type(..., '$.executionV5') IS 'true'` 判定开启状态，防止非布尔异常值误触发。群任务跨轮完成去重比较配置快照时忽略 `$.executionV5` 差异，使开关切换不破坏已验证合入成果的零调用复用；原生会话 `history_hash` 同步忽略用户消息上的 `routingTraceV5`。

成员级 `traceV5` 仅写入 `swarm_events` 中 `kind='finished'` 的 `payload_json.telemetry.traceV5`，单条事件预留 256 KiB 页预算（超出时降级为 `{"granularity":"unavailable","partial":true}`），不写入 `swarm_group_messages.telemetry_json`。既有或关闭期间产生的运行事件保持原样，重开或再次开启开关后不补造历史明细。原生线程恢复做累计用量差值（`usage_delta`）时保留前后快照的 `partial` 标记，防止残缺快照在差值化后被误判为完整计量。`GetBotRuns` 读取 `swarm_events` 时与 `swarm_turn_runs`、`swarm_trees` 关联校验运行归属，范围不匹配时返回空事件数组。

## 21 收据来源及完成判定 · 2026-12-30

复用 v5 的 `swarm_group_turns.config_snapshot_json`、`swarm_group_messages.telemetry_json` 和群消息、轮次索引，不增加表或外键。任务选择的验证方法冻结到授权策略。宿主在发布前写独立的群系统消息，记录授权文件摘要、环境摘要及退出码。仅接受同群、同一会话、同绑定与授权版本、相同代码、命令、环境和匹配配置下，由宿主在已完成轮次实际签发的成功收据。复用只引用原始轮次，不串接复用记录。条件变化、原轮未完成、失败、结果未知和指定独立复核不得命中。继续沿用群记录的保留与删除周期。

整轮结算检查必要验证是否存在。处于暂存状态的修改在发布后同步群消息、运行终态和 finished 事件，崩溃时保留待核状态。真实文件和授权代次在验证及发布路径分别核对，仍需通过工作区的三方合并及原子写回检查。单个成员的成功不能替代整轮结果。

## 20 分级执行与最终回执 · 2026-12-30

复用 v5 既有表，不新增外键。执行分级及问候策略保存在 `swarm_settings.prefs_json`，成员的轻量授权、受控编辑授权及预设内容属于原 Bot 配置。授权发生变化时更新授权版本。群轮次冻结执行开关和策略，任务范围、输入摘要与依赖版本仍由 §19 的槽策略保存。

预设回复标记来源与 0 Token，排除在最近模型健康成功记录之外。问候轮次在群消息中标明路由，默认不进入后续编码提示。宿主查询不启动模型。成员执行的计量与路径保存在进度消息和 finished 事件里，工作台重开后可读回。受控修改在轮末按真实合回结果同步消息、运行回执和事件。无可靠终态时不把缺失用量填零。

## 19 任务身份、依赖与整轮结算 · 2026-12-30

沿用 v5 的 23 张业务表，未新增表、外键或索引。新开关及账号约束保存在 `swarm_settings.prefs_json`。群轮次保存有效派发开关、授权代次和任务清单，按内容核实的复用项另记任务 ID。消息发送的请求摘要覆盖可选的任务计划，回执仍以 `swarm_ops` 原身份查重。

`swarm_turn_dispatches.plan_item_id` 和 `swarm_slots.branch_key` 绑定本轮及任务摘要。摘要包含执行成员、配置和权限、工作区范围、已冻结文件与所依赖的交付版本、交接及任务目标。原始运行 ID 仍独立生成。槽策略保存分工与输入摘要，换代校验旧槽、代次、版本和原任务权限，按新运行保存执行回执。租约事务内检查全局、引擎、Bot 与同账号的容量。

整轮核对每个必需槽的终态、出清回执或有效复用凭据。主动停止、缺失终态、冲突、门禁失败和自动发布任务仍有未合入补丁时不能报告完整成功。CoW 快照与文件版本只在轮次暂存目录存在，群消息保留实际变更、补丁与核验结果。

## 18 上下文开关与线程换新记录 · 2026-12-30

沿用 v5 存储结构。完整群消息由 `swarm_group_messages` 保存，临时检索结果只在本轮成员间共享。附件正文读回前校验长度和摘要，`proof_json.sourceTruncated` 缺失时保守标为可能截断。复用原始资产和绑定，不另建摘要库。

`swarm_settings.prefs_json.contextV4` 可缺省，群轮次在配置快照保存生效值。显式切换上下文配置时清除 `owner=native-v4` 检查点并更换代次。检查点内部增加 `turns`、`first_input`、`last_input`，旧值可缺省，配置指纹不符则冷启动。原生恢复和换新都沿用整轮结算事务，离开已确认线程后不得沿用旧计量基线。未确认换新、回到已淘汰线程时按不确定结果处理，禁止自动重派。

## 17 原生会话确认和用量归属 · 2026-12-30

沿用 v5，无新表、外键或迁库。设置存于 `swarm_settings.prefs_json`，切换 `nativeSessionV4` 轮换内部代次并清理旧恢复记录。群轮次在配置快照记录开关状态。

`swarm_host_sessions` 的 `owner=native-v4` 专供宿主。唯一索引 `(owner,host_ref)` 按工作台会话和成员的摘要定位，`title` 为工作台会话 ID，`roster_sha` 的内部 JSON 保存原生句柄、配置指纹、已确认消息数及前缀摘要、计量基线。工作台普通会话、v3 的 resume 与 v4 记录互不当成对方使用。发送前在短事务内取出并删除旧记录。原生线程的变更无法回滚，故中断后不重用旧记录。只有整轮成功、当前尝试已结束且进程已出清、成员版本与历史前缀一致时，在结算事务内写回。成员配置变化或停用后撤销对应记录。

Codex 0.180.0 恢复时回报线程累计用量，同线程对已确认的计数逐字段求差。累计倒退、身份不符或无法得到可信当轮差值时阻止自动重派。Pi 按消息去重，Claude 优先使用最终 result。成员执行用量可由 `swarm_events` 的 finished 及群成员进度消息读回。轻量路由将用量另存用户消息 `telemetry_json.routingUsage`，与成员执行分开。

## 16 群聊游标与附件引用 · 2026-12-30

沿用 23 张 v5 表。普通会话由 `idx_messages_group_seq` 支持按群、序号读取。混有旧版迁移记录的会话按创建时间和序号排序，在写端启动时幂等补建 `idx_messages_group_time_seq`。新分叉使用独立消息 ID，按展示顺序插入，脱离原执行和轮次引用。群聊工作台视图要求存在可见会话，群和会话所属项目均不能已移除。

`swarm_assets.proof_json` 记录预览摘要和准备作用域，正文仍按脱敏全文摘要去重。分块只在整批提取与绑定校验后写入。目录锁协调资产发布和清理，元数据提交失败清理本次新建目录，配额淘汰在提交后删文件。未具备准备凭据的旧资产保留历史可读性，重新作为新附件提交时须重新添加。

## 15 群聊路由与阶段补丁 · 2026-12-30

沿用现有 v5 表。`swarm_settings.prefs_json.groupEngineV2` 缺省为 true。受理时将本轮值冻结到 `swarm_group_turns.config_snapshot_json`，供子运行读取。群消息复用 `swarm_group_messages.content_md`、`telemetry_json` 和 `merge_status`，字段含义见 [接口文档 §16](api.md)。

暂存期间将各成员的补丁封存到 `swarm_assets`，保留待发布提示。轮末提交后替换提示并更新状态，成功时将对应补丁证明的 `originalStatus` 更新为 `merged`。停止或被拒绝时保留可审阅补丁。用户表仍为 23 张，外键数为 0。

## 14 执行观测与持久化 · 2026-12-29

沿用 v5，无表结构变更。运行中只更新本轮内存。终态在会话消息的 `activity` 留下展示摘要，模型上下文剔除该字段。群聊按 runId 复用 `swarm_group_messages.telemetry_json`，单 Bot 的节点从 `swarm_events` 的 finished 事件读回统计。缺失不补零，旧记录不回填。

## 13. 当前工作台的存储归属（2026-12-29）

第 12 节保留早期试用记录。当前协作工作台使用 `collaboration/swarm.db`，现场 `schema_migrations` 最大版本为 5。本轮不改表、不迁库、不新增外键。

| 记录 | 用途 |
|---|---|
| `swarm_settings.prefs_json` | 解析有效项目、目录及授权身份。只读面板不接受渲染进程直接给出的项目根路径。 |
| `swarm_host_sessions.roster_sha` | 工作台原有会话快照保存已确认的工具及 `soloProfile`。分栏的临时选型不改历史。独立会话的私有目录沿用原会话 ID。 |
| `swarm_bots.config_json` | 直连选择保存 `agent=direct`、`providerId`、`model` 和 `permissionMode=chat`。DSH 使用 `agent=dsh`。供应商密钥不进入 Bot、运行记录或命令行。 |
| `swarm_slots.policy_json` 与运行回执 | 按授权版本、工具、供应商、型号和权限筛选匹配记录，避免把旧配置的成功当成新配置的可用证明。 |

额度保留在本次窗口的内存快照中。Pi 的独立选择器不会创建工作台聊天记录。供应商和模型仍由 AionCore 管理。

## 12. 本地项目与会话（本地试用）

本轮统一界面不迁库。AionCore 原生会话仍归原生存储。独立数据根 swarmbot-fusion/collaboration/workbench.sqlite3 由 swarm-workbench 单写，state 保存 Bot、群、项目及会话索引；intents 绑定发送意图摘要；native_history 以内部会话 ID 存储按需读取的原工具记录。来源按项目、工具、原 ID 去重；隐藏保留索引防重现，禁直接永久删除外部历史。相同路径的原生与工具会话只在视图内归组，不授予新权限。

## 11. 协作单写者与独立轮次（v1.4-design.1 · 待实施）

以下是**目标结构**。当前 S/lib.rs:18 仍为 3。以 S/storage.rs:216–410,929–945 的建库文本为 v1～3 实现基线（12 表），下方 §10 的 DB-06 三列为拟 v4（仍为 12 表），DB-07 已撤销，本节增加拟 v5。v1 的历史迁移名保留不改；不因 UI 切换重编号。§1～7 的双库、TS 写者、跨文件配置提交假设不进入本版。独立实例单所有者，SQLite WAL、单写、短 IMMEDIATE 事务；启用持久同步与有限 busy 等待，读连接 query_only。目录 0700、库/WAL/SHM 与工件 0600，主库和目录同受保护。禁止新增外键，所有关系和授权由 Rust 同事务校验。 修订未落地的 v4、v5，不重新编号。若发现同版本而结构与本版指纹不符（包括上次未发布草案）即拒写，禁止自动兼容。

### DB-09 · v5_fusion：配置、意图、宿主和直派

以下三个 SQL 块按顺序组成**同一次 v5**，只在核准 v4 后执行，禁止逐块上线。所有 *_ms 为 UTC 毫秒；ID 为本实例生成的不透明字符串；JSON 由版本化 Rust 类型严格编解码，禁任意 Map 透传，读取解码失败拒绝相关动作。令牌、登录材料、密钥、技能全文和浏览器资料不进库。

```sql
CREATE TABLE swarm_bots(
 id TEXT PRIMARY KEY NOT NULL, revision INTEGER NOT NULL CHECK(revision>0),
 grant_epoch INTEGER NOT NULL CHECK(grant_epoch>=0),
 config_json TEXT NOT NULL, restrictions_json TEXT NOT NULL,
 retired_ms INTEGER, changed_ms INTEGER NOT NULL
);
CREATE TABLE swarm_settings(
 id INTEGER PRIMARY KEY CHECK(id=1), revision INTEGER NOT NULL CHECK(revision>0),
 prefs_json TEXT NOT NULL, active_build TEXT NOT NULL, updated_ms INTEGER NOT NULL
);
CREATE TABLE swarm_ops(
 id TEXT PRIMARY KEY NOT NULL, actor TEXT NOT NULL, scope TEXT NOT NULL,
 op TEXT NOT NULL, intent TEXT NOT NULL, digest TEXT NOT NULL CHECK(length(digest)=64),
 state TEXT NOT NULL CHECK(state IN ('accepted','running','done','denied','failed','unknown')),
 target_id TEXT, result_json TEXT, updated_ms INTEGER NOT NULL,
 UNIQUE(actor,scope,op,intent)
);
CREATE INDEX idx_ops_unsettled ON swarm_ops(state,updated_ms,id)
 WHERE state IN ('accepted','running','unknown');
CREATE TABLE swarm_host_sessions(
 id TEXT PRIMARY KEY NOT NULL, owner TEXT NOT NULL, host_ref TEXT NOT NULL,
 title TEXT, project_id TEXT, seq INTEGER NOT NULL CHECK(seq>=0),
 roster_sha TEXT, context_epoch INTEGER NOT NULL, UNIQUE(owner,host_ref)
);
CREATE TABLE swarm_direct_turns(
 id TEXT PRIMARY KEY NOT NULL, actor_id TEXT NOT NULL, operation_id TEXT NOT NULL UNIQUE,
 session_id TEXT, kind TEXT NOT NULL CHECK(kind IN ('direct','delegate','test','retry')),
 project_id TEXT NOT NULL, input_json TEXT NOT NULL, config_json TEXT NOT NULL,
 status TEXT NOT NULL CHECK(status IN ('pending','planning','running','verifying','recovering',
 'waiting_user','stopping','stopped','completed','partial','failed')),
 cancel_epoch INTEGER NOT NULL DEFAULT 0, stop_id TEXT UNIQUE, revision INTEGER NOT NULL,
 started_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL, finished_ms INTEGER
);
CREATE INDEX idx_direct_session ON swarm_direct_turns(session_id,started_ms DESC,id DESC);
CREATE INDEX idx_direct_active ON swarm_direct_turns(status,id) WHERE finished_ms IS NULL;
CREATE INDEX idx_direct_actor ON swarm_direct_turns(actor_id,started_ms DESC,id DESC);
CREATE INDEX idx_direct_owner_session ON swarm_direct_turns(actor_id,session_id,started_ms DESC,id DESC);
```

| 事实与键 | 字段、所有者和不变量 |
|---|---|
| swarm_bots | 一 ID 一行，config_json 对应设计 §5.1 的 26 字段，保存前验证 id 一致；restrictions_json 记不兼容项、危险项重配和已核程序身份引用，不含秘密。grant_epoch 单调，只要撤权先增再限制。revision 是配置 CAS，retired_ms 是历史墓碑；恢复或重建不能继承旧授权。 |
| swarm_settings | 单行 prefs_json 保存总开关、更新、并发、保留、语言/主题、首用阶段、维护状态（D-17 起不含默认技能状态）；active_build 是已核对激活结果，不用它单独证明当前执行版本。有效覆盖另算。版本/权限异常禁止派工。 |
| swarm_ops | actor 为受信主体，scope 为实例内群/会话/直派/管理/父尝试等带类型域。intent 为稳定意图，digest 为还原业务摘要。target_id 指原受理对象，result_json 记录签发前的批量对象、结果引用、诊断短码或维护阶段；状态按操作语义，受理完成不代表任务已完成。副作用相关幂等墓碑不能随历史清理消失。IM 使用渠道账号+发送者和原始投递标识的稳定域，目标群和绑定版本进摘要，不换群重派。 | scope 不得使用随重连变化的窗口引用、bootId 或临时授权票。
| swarm_host_sessions | owner+host_ref 唯一，来自本实例可信会话事件。标题可空，seq 单调，project_id 仅指授权归属，context_epoch 换代时清名单摘要；凭据不持久化。 |
| swarm_direct_turns | 不建假群，独立 actor、operation、可空 session、根项目、冻结输入和配置、停止与修订。无目录用明确未归属标记。与 swarm_group_turns 的 ID 命名空间互斥，新直派以 `d:` 作命名空间标识，先核旧 ID 无碰撞，禁止同 ID 跨表。group 的 execution_id 继续唯一；独立轮以 operation_id 对应执行。 | direct/test 可无宿主会话，delegate 必须验有效会话。快照含本人核准的工作根身份、范围和授权代次。历史按 actor 查，禁在群消息里补造记录。 入口先解析已鉴权的 group 或 direct 判别联合，使用完整 ID 等值匹配对应表及 actor/群；命名前缀仅防碰撞，不作为授权、LIKE 匹配或失败后跨表探测依据。

**配置切换。** 群归档和删除一种物理状态两种语义：沿 S/storage/groups.rs:250–284,324–346,542–600 的状态和最后有效生命周期审计判断，仅 group.archive 可恢复；不能见 deleted 就恢复。保护最近一次生命周期与绑定身份审计，GC 不能删除。旧独立资料仅在本人批准的隔离副本读 bots.json、bot-details.json、bot-write-epochs.json 和设置；保留旧离线类型为兼容域，不能用它伪造七类之一。旧缺失字段标 legacy/待重配，不从插件补读。Bot 变更先查活动群主和成员索引、配置中的 Peer/备援引用、在途槽；管理写按修订串行，引用依赖按有界批扫描并在提交前比配置总修订，变则重查。配置变更同时推进 settings.revision，不做逐 Bot 磁盘写事务。插件导入在事务外读取一次稳定快照、校验和预览，确认重验后同一事务写 bots、swarm_import_logs、ops 和审计；before/after 是定序配置摘要，唯一 (actor_id,client_import_id) 保留，不再跨 JSON 文件改名。冲突按本地已存在跳过，不覆盖。

### DB-10 · 一轮多根、多槽与恢复

```sql
CREATE TABLE swarm_slots(
 id TEXT PRIMARY KEY NOT NULL, turn_id TEXT NOT NULL, dispatch_id TEXT NOT NULL,
 branch_key TEXT NOT NULL, root_run_id TEXT NOT NULL, parent_slot_id TEXT,
 epoch INTEGER NOT NULL CHECK(epoch>=1), current_run_id TEXT UNIQUE,
 cancel_epoch INTEGER NOT NULL DEFAULT 0, phase TEXT NOT NULL CHECK(phase IN ('waiting','active','replacing','closing','closed')),
 policy_json TEXT NOT NULL, recovery_json TEXT NOT NULL, updated_ms INTEGER NOT NULL,
 UNIQUE(dispatch_id), UNIQUE(turn_id,branch_key)
);
CREATE INDEX idx_slots_turn ON swarm_slots(turn_id,root_run_id,id);
CREATE INDEX idx_slots_parent ON swarm_slots(parent_slot_id,id);
CREATE INDEX idx_slots_root ON swarm_slots(root_run_id,phase,id);
CREATE TABLE swarm_relations(
 src TEXT NOT NULL, kind TEXT NOT NULL, dst TEXT NOT NULL, epoch INTEGER NOT NULL,
 payload_json TEXT NOT NULL, PRIMARY KEY(src,kind,dst,epoch)
) WITHOUT ROWID;
CREATE INDEX idx_rel_target ON swarm_relations(dst,kind,src);
CREATE TABLE swarm_leases(
 run_id TEXT PRIMARY KEY NOT NULL, slot_id TEXT NOT NULL, epoch INTEGER NOT NULL,
 engine TEXT NOT NULL, bot_id TEXT NOT NULL, model_key TEXT NOT NULL,
 task_key TEXT NOT NULL, root_identity TEXT, tokens_reserved INTEGER,
 phase TEXT NOT NULL CHECK(phase IN ('reserved','released','draining','unknown')),
 UNIQUE(slot_id,epoch)
);
CREATE INDEX idx_leases_bot ON swarm_leases(bot_id,task_key,model_key);
CREATE INDEX idx_leases_engine ON swarm_leases(engine);
CREATE INDEX idx_leases_root ON swarm_leases(root_identity);
ALTER TABLE swarm_turn_runs ADD COLUMN fusion_v5 INTEGER NOT NULL DEFAULT 0 CHECK(fusion_v5 IN (0,1));
CREATE TRIGGER require_fusion_v5 BEFORE INSERT ON swarm_turn_runs
WHEN NEW.fusion_v5!=1 OR NEW.slot_id IS NULL OR NEW.slot_epoch IS NULL
BEGIN
 SELECT RAISE(ABORT,'missing fusion attempt');
END;
CREATE UNIQUE INDEX idx_fusion_slot_epoch ON swarm_turn_runs(slot_id,slot_epoch)
 WHERE slot_id IS NOT NULL AND slot_epoch IS NOT NULL AND fusion_v5=1;
CREATE INDEX idx_fusion_run_parent ON swarm_turn_runs(parent_run_id,run_id);
CREATE INDEX idx_fusion_run_root ON swarm_turn_runs(root_run_id,run_id);
CREATE INDEX idx_fusion_run_dispatch ON swarm_turn_runs(dispatch_id,slot_epoch DESC);
ALTER TABLE swarm_turn_runs ADD COLUMN handoff_revision INTEGER NOT NULL DEFAULT 0 CHECK(handoff_revision>=0);
ALTER TABLE swarm_turn_runs ADD COLUMN latest_handoff_json TEXT;
ALTER TABLE swarm_turn_runs ADD COLUMN last_activity_ms INTEGER;
```

- 同事务按可信域选群或独立轮，一个逻辑计划项可多枝，**一枝一派发一槽**。logicalItemId、冻结任务摘要、比较组、档键和分支次序存 policy_json。branch_key 为本轮稳定分支键，不拼展示字符串；member 用分支键作 plan_item_id，原逻辑项只发一次消息。dispatch_id 唯一定位槽，receipt_id 只指本枝当前获准运行，不让多个模型覆盖同一列。planner/summary 各限一条，Peer 和回程按 member 另分配 plan_order 和唯一分支键。旧数据主键不动。
- **派发状态只在 swarm_turn_dispatches.dispatch_state**：queued/starting/accepted/settled/cancelled/unknown。swarm_slots.phase 是槽生命周期 waiting/active/replacing/closing/closed，与 d.phase=planner/member/summary 不同。queued 等待槽 current_run_id 为空；内部预留根 ID 未准入不生成运行历史。认领时核当前轮、槽、调用者、配额，在同一短事务写 current_run_id、epoch、租约和首次运行（根初代使用预留根 ID）。比较批整体预占、全部通过才可领取，拒绝整组回滚；每枝完成先独立结算，再聚合。
- swarm_relations：kind=depends（槽→上游槽）、mail（源槽→目标，payload 中保留按序待验/已消费的依赖版本与补偿结果）、return/context/read/retry/supersedes（运行→关联运行）。同一版本同边幂等。闭包按根核归属及无环，禁止替换时隐式销毁子链。继承和重验状态同步入账。recovery_json 记尝试上限、已试成员、自动机会、进度、继承及补偿结果。换代分两次短事务：首笔将原槽 active 或可恢复 closed CAS 到 replacing，保留旧指针与代次，冻结原父、直接子集合和 opId。确认旧实例出清、无未决发布后第二笔 CAS 同时核 stop、当前代和父子归属，写新运行、当前指针与 epoch+1，d.dispatch_state=starting、清旧 receipt_id；同时重新核配额、取消代、权限与交接资格，后续仍经 release；复用同一 dispatch_id 但不回到可首发的 queued。子槽 parent_slot_id 稳定，原父写 origin_parent 边；有效直接子运行的 parent_run_id 与恢复规格同步指向继任者，历史终态不重写，按原边可查。旧回调按 runId+epoch 核对，不得用旧父收割新子。失败明确清退子项，未知保护。
- swarm_leases 仅保留未出清或待核配额，reserved→released 表示已放行而非返还；draining/unknown 仍计费占位。总量 ≤50，按实际 engine、bot_id、档、不可变任务键和根身份同事务核验后插入，不以后台缓存算名额。tokens_reserved 缺失不是 0。验证所有退出与授权后才能 DELETE，累计用量和结算证据另存。进程未证不得 TTL 自动释放。
- 运行表历史不能假设任意 (slot_id,slot_epoch) 都唯一。新运行另以 v5 明确标记建立局部唯一，旧行默认 0；索引不承担跨历史去重，历史读取按 run_id。所有旧写者在实例与版本握手处拒绝。

**直派与旧 SQL 的分界。** 无群先查 actor+稳定域+op+intent。受理同事务写 ops、direct_turns、派发、槽和审计；加载 owner、execution、cancel_epoch 和冻结快照用判别域分支，不 JOIN 群轮。完成写 runs/events/assets 与独立轮 revision；停止、重开扫两域各自未决轮，再核 ops、槽、租约、出清与发布。仅 d.receipt_id 为空不能证明未启动，已认领崩溃不能擅自重置 queued。

**最新交接。** 每次调用独立 intent，digest 含运行、代次和交接。核当前活跃父及权限，done 在同一事务核未收口的直接子项（含待领子槽），递增 handoff_revision，写 latest_handoff_json、last_activity_ms、事件及回执；提交后才 ACK。子准入反查父未终交接且未关闭。partial 允许推进；失败保留上一版。空响应恢复按同一终态事务的子项快照判。

**全阶段槽键。** v5 每条派发都要槽，不仅是比较分支。planner 和 summary 的 branch_key 分别为固定 `lead:planner`、`lead:summary`，plan_item_id 为空；每轮各最多一条。单档、直派、测试、比较、Peer、回程均为 member，branch_key 与 plan_item_id 取同一个 `m:<服务端生成的分支 UUID>`。重复受理按操作账取原分支，不再生成。不同档一枝一 dispatch_id，换代不换枝；每条 dispatch_id 恰有一个槽。真实尝试统一写 fusion_v5、slot_id 与 slot_epoch，含群主与汇总。每个槽显式保存 recovery_json.maxEpochs；原 Z 通用创建默认 4，传 CreateSlotRequest 时也显式写 4，不能走 Rust 默认 3；获准的更严上限和旧槽按实际冻结值，缺证禁自动修复。上限含首代，不能推出自动备援次数。

### DB-11 · 事件、运行历史与工件

```sql
CREATE TABLE swarm_trees(
 root_run_id TEXT PRIMARY KEY NOT NULL, turn_id TEXT NOT NULL, session_id TEXT,
 project_id TEXT NOT NULL, started_ms INTEGER NOT NULL, finished_ms INTEGER,
 run_count INTEGER NOT NULL CHECK(run_count>=0), gc_state TEXT NOT NULL,
 cancel_epoch INTEGER NOT NULL DEFAULT 0 CHECK(cancel_epoch>=0), stop_op_id TEXT
);
CREATE INDEX idx_trees_project ON swarm_trees(project_id,started_ms DESC,root_run_id DESC);
CREATE INDEX idx_trees_time ON swarm_trees(started_ms DESC,root_run_id DESC);
CREATE INDEX idx_trees_session ON swarm_trees(session_id,started_ms DESC,root_run_id DESC);
CREATE INDEX idx_trees_gc ON swarm_trees(gc_state,finished_ms,root_run_id);
CREATE INDEX idx_trees_turn ON swarm_trees(turn_id,root_run_id);
CREATE TABLE swarm_events(
 id INTEGER PRIMARY KEY AUTOINCREMENT, root_run_id TEXT NOT NULL, run_id TEXT NOT NULL,
 run_seq INTEGER NOT NULL CHECK(run_seq>0), kind TEXT NOT NULL, at_ms INTEGER NOT NULL,
 payload_json TEXT NOT NULL, UNIQUE(run_id,run_seq)
);
CREATE INDEX idx_events_root ON swarm_events(root_run_id,id);
CREATE TABLE swarm_assets(
 id TEXT PRIMARY KEY NOT NULL, run_id TEXT, turn_id TEXT NOT NULL, kind TEXT NOT NULL,
 relative_key TEXT NOT NULL UNIQUE, seal_sha TEXT NOT NULL, state TEXT NOT NULL,
 proof_json TEXT NOT NULL, updated_ms INTEGER NOT NULL
);
CREATE INDEX idx_assets_owner ON swarm_assets(turn_id,run_id,kind);
CREATE INDEX idx_assets_gc ON swarm_assets(state,updated_ms,id);
CREATE INDEX idx_patch_by_ref ON swarm_patch_applies(patch_ref,turn_id);
```

- trees 以物理根归属；一轮多个根按根批读。会话项目修正时仅以可信宿主事件重算同会话投影，执行快照不改。gc_state 区分 active/protected/eligible/collecting/collected，run_count 含历代；分页不以项目显示名作键。历史运行未映射按原账只读批查，不因缺新表行丢历史。 根受理后预留，run_count=0 不作已执行展示。按 owner→session→roots 确认归属和访问权，再批取物理树。conv: 仅为投影键，不生成伪运行。
- events.id 作为实例增量，run_seq 控制节点顺序和去重。kind 覆盖 task、thinking（只存允许显示的进度，不采集私有推理）、tool_start、tool_end、message、handoff、error 及控制/额度/收尾。payload_json 为有界、脱敏的变化或工件引用，禁止全输出重复塞进事件。重复序同摘要忽略，异参隔离，断序读回补齐，不能直接跳过。聚合进度、through_source_seq、可见群消息和 revision 一次提交，提交后才通知。终态还要同时写 terminal_receipt_json 和已验证 drain_receipt_json 或继续未决；独立轮不写群消息。
- assets 按 turn_id、可空 run_id、kind 对应成员、普通手动 Markdown/补丁、日志、输出、事件片段、快照或沙箱。relative_key 只解析私有根中受控条目，绝非用户路径。seal_sha 对应内容或清单，proof_json 含归属、引用、原件状态、发布及清理证据；state=live/held/eligible/collecting/removed/unknown。仍被引用、未决、可应用或有链接保护。按保留记录上限从最旧合格终树起算，选中后再核整树、依赖、引用和归属；先标 collecting 防新增引用，事务外复核句柄与私有身份再清，最后写 removed 与数量。不能证实保留 unknown。用户另存文件、历史幂等键、群可见消息和持久收据不随 GC 删除，重启按清理意图继续核账。

### DB-12 · 写入、迁移和回退

1. **许可时序**：业务键唯一受理 → 单写者以 queued+当前取消代认领，写运行、绑定槽、占用或接管本批配额 → 校验冻结载荷、引擎及授权 → TurnGate 后短事务复核当前槽/权限/额度并同事务写 d.dispatch_state=accepted、receipt_id=run_id 和一次性 released → 事务外仅向已核预备进程释放任务（无预备需求者才可直接启动） → 结果、收割、账本结算。只要过了可发边界且事实不明就记 unknown；不得拿 queued 快照判断已经认领的尝试。派发资格只取业务授权及资源状态，不读取自选技能。 前置进程不接收任务。认领 starting 即排除二次首发，外部 ACK 不决定是否已发。出站前核 (turn,dispatch,slot,epoch,current_run_id)、取消向量与 current_run_id 对应许可。迟到证据可补原 run，只有当前指针和许可相符才更新当前卡及聚合。停止与换代竞争不靠两个请求是否同键。
2. **停止与文件**：群按 (group_id,id) 或独立轮按 (actor_id,id) 固化 stop_id/cancel_epoch；单节点用 slots.cancel_epoch+目标代，整树用 trees.cancel_epoch+stop_op_id，批量在 ops 固化根清单并先封准入再分段收尾。整轮无运行的 queued 也撤销。逐槽创建取消围栏，未进入许可者取消。先记意图再实际交换，核旧 slot_epoch、admitted_epoch 与本次许可。S 的 swarm_artifact_intents.binding 主键用于占用**发布段**，不能当所有 CoW 实例的全程锁；预备副本按运行独立，真实根按物理身份归并并防父子交叠。手动沿 DB-06 的唯一键和 publish_granted；直接轮以独立归属和运行证据替换群消息锚，未绑定群不得伪造 anchor，独立预览身份记于 assets.proof_json（actor、directTurnId、run/epoch、工作根授权与代次、原件和所有变更路径），不插伪 swarm_export_previews；原一次票和业务唯一键不放松。新目录撤权、停止、清理均经同一写者串行核准。交换结果按文件记录预期前后摘要、父身份、备份、操作 ID 和收据，未决阻塞该根而不阻塞别群停止。 活动根预留也纳入停止；确认清单和停止栅栏在一次短事务生效，分批的是收割，不是权限撤销。调度必须逐项等值比对准入时的轮、根和槽取消代，禁止与 slot.epoch 作大小比较。根停也拦截由已停根派生的后续分支，不影响没有被选中的独立根。
   **按域分支的必经检查**（S/storage.rs:1737–1744,2020–2024、storage/artifacts.rs:44–68,346–352、delivery.rs:131–151,233–238,339–342）。选型使用 API 的判别字段和 owner 精确等值查询，不能靠 ID 前缀或失败后换表。群路径沿原绑定和消息锚；以下独立路径完全不依赖 swarm_groups、swarm_group_turns、swarm_group_messages 或 swarm_export_previews。原 anchor NOT NULL 不变。

   - **受理/认领**：授权根由本人操作写入 swarm_ops（op=rootGrant，target_id 为授权 ID，result_json 有 actor 绑定、当前 grantEpoch、有效状态和目录身份摘要，撤权在同一写者内更新并审计）。直派 config_json 冻结授权记录主键与当时代次、范围和策略。按 actor_id、directTurnId、operation_id 取轮，用派发表及槽联查，核有效状态、未停与期望代；唯一认领和许可按本节第 1 项，**旧群 JOIN 换成独立轮条件**。只接受受信内部运行身份，不让外部指定 actor_id。
   - **运行许可**：令 t 为独立轮、d 为派发、s 为槽、r 为运行、b 为物理根。必须同时满足 d.turn_id=t.id、s.dispatch_id=d.id、s.turn_id=t.id、r.turn_id=t.id、r.dispatch_id=d.id、r.slot_id=s.id、r.slot_epoch=s.epoch、s.current_run_id=r.run_id、b.root_run_id=r.root_run_id=s.root_run_id（逐对比较）、b.turn_id=t.id。启动时 d 为 starting，许可提交变 accepted 并绑定 d.receipt_id；自动发布另核 accepted、d.receipt_id=r.run_id、成员写权、原许可和未停。停止仅 CAS 该 actor 的独立轮 stop_id、cancel_epoch 和 revision，撤 queued 并封树，按第 2 项收口；读取、结算与对账只更新独立轮，不写群消息。
   - **手动提案**：在生成时封存一条 swarm_assets，id=patchId、kind=direct_patch，turn_id、run_id 与上述链完全匹配。proof_json 保存来源状态、grantOpId、版本、manifest 摘要、patch 摘要、完整 changedPaths、原范围、根身份与发放记录；原件不是通过 UI 补写。查询只读；prepare 先验终态、d 为 settled、receipt_id 对应该运行、出清与合并资格，再核当前授权，签一次票，**不插旧群预览表**。confirm 按 DB-06 的 (turn_id,actor_id,client_apply_id) 和 apply_seq 申请与发放，真实发布前与自动路径同根互斥。先查已应用同参记录再判是否能新写，未决只查。
   - **崩溃恢复**：以独立轮、run、asset、授权记录、swarm_patch_applies、意图、文件日志与发布收据交叉核对。原件缺失、跨域、授权已撤或进程未知不能新增许可；已发布但应答丢失只按同一版本补账。GC 同时检查两域，判无群引用绝非直派工件可删证据。
3. **迁移**：先核根、单写者锁、原版本连续性及历史表/索引/触发器；停新写、对账，私有整根一致备份与校验还原，不在线拷贝裸 DB。隔离副本依次 v1→2→3→4→5；无库从 v1 建，不能跳过旧表校验。在已有 v4 上 BEGIN IMMEDIATE 后执行三块 DDL，按 PRAGMA table_info/index_list、sqlite_schema、integrity_check、foreign_key_list 检查，最后登记 `(5,'v5_fusion',now_ms)` 再提交。v5 重开只验结构；未来版、错名、跳号、同名异构拒写。版本检测同步 S/lib.rs、storage.rs、诊断和 v05_contracts（新版未来版本为 6，旧 v4 阶段仍拒 5）。维护时建索引，记录占锁与空间，迁移不占首屏。
4. **历史**：旧资料不自动导入或写回原安装。仅在获准副本按 run_id、根、旧配置和原件生成可证历史投影，分批记录水位并重核归属；旧 run 不回填活跃许可或未证状态，歧义只读保留。新数据一致后切独立指针。中断回滚 DDL 或恢复旧快照，不混跑；若有新业务则隔离保留、完成对账后再决定兼容回退，不能降库、重写用户文件或删除未决凭据。
5. **性能**：新入口按以下参数化键集读取，首批用独立无前驱语句，不拼 OR，批查没有每卡一个查询。对照 EXPLAIN QUERY PLAN 的目标：项目走 idx_trees_project，事件走 idx_events_root，当前槽按唯一键，同档占用走 idx_leases_bot；全项目改 idx_trees_time。审计按原目标/时间索引。代表性 10 万消息、5000 轮、保留树边界、WAL 并发、磁盘错误及崩溃恢复仍待许可实测。短事务不得含文件遍历、CLI、HTTP 或等待用户。

```sql
SELECT root_run_id,turn_id,started_ms FROM swarm_trees
 WHERE project_id=? AND (started_ms,root_run_id)<(?,?)
 ORDER BY started_ms DESC,root_run_id DESC LIMIT ?;
SELECT id,run_id,run_seq,kind FROM swarm_events
 WHERE root_run_id=? AND id>? ORDER BY id LIMIT ?;
SELECT current_run_id,epoch,phase FROM swarm_slots WHERE dispatch_id=? AND branch_key=?;
SELECT task_key,model_key FROM swarm_leases WHERE bot_id=?;
SELECT id FROM swarm_direct_turns WHERE actor_id=? AND session_id=?
 AND (started_ms,id)<(?,?) ORDER BY started_ms DESC,id DESC LIMIT ?;
SELECT root_run_id,cancel_epoch FROM swarm_trees WHERE turn_id=?;
SELECT run_id,slot_epoch FROM swarm_turn_runs WHERE dispatch_id=? ORDER BY slot_epoch DESC LIMIT 1;
```

**本版空库机制核对。** Python sqlite3 / SQLite 3.53.3，按 S 的 v1～3、§10 的 DB-06 三列 和本版三个 v5 块：12 → 23 表，外键 0、integrity_check=ok，回滚 12 表。上述七句空库 EXPLAIN QUERY PLAN 依次命中 idx_trees_project、idx_events_root、dispatch_id 唯一索引、idx_leases_bot、idx_direct_owner_session、idx_trees_turn、idx_fusion_run_dispatch。不代表实际 Rust 二进制、存量数据、锁竞争或性能验收。

**直派 prepare 的索引探针。** 以下仅为候选身份定位 SQL，不是全部准入；另按上面的状态、授权与原件规则在同一事务重验。status/reconcile 不得把未命中这条当前槽查询当作未曾发布，需再按独立历史身份读原收据。

```sql
SELECT t.id,r.run_id,d.receipt_id,s.epoch,a.seal_sha,a.proof_json
FROM swarm_direct_turns t
JOIN swarm_turn_dispatches d ON d.turn_id=t.id
JOIN swarm_slots s ON s.dispatch_id=d.id AND s.turn_id=t.id
JOIN swarm_turn_runs r ON r.turn_id=t.id AND r.dispatch_id=d.id
  AND r.slot_id=s.id AND r.slot_epoch=s.epoch AND r.run_id=s.current_run_id
JOIN swarm_trees b ON b.root_run_id=r.root_run_id AND b.root_run_id=s.root_run_id AND b.turn_id=t.id
JOIN swarm_assets a ON a.turn_id=t.id AND a.run_id=r.run_id
WHERE t.actor_id=? AND t.id=? AND r.run_id=? AND a.id=? AND a.kind='direct_patch'
  AND d.phase='member' AND d.dispatch_state='settled' AND d.receipt_id=r.run_id;
```

本次在同一空库追加验证下方第八句直派身份查询：六个参与表均为 SEARCH，分别按资产 ID、直派轮 ID、当前运行唯一键、派发状态/轮/ID、运行归属、轮/物理根定位；未见 SCAN。仅证明 SQL 与索引可达，不证明真实状态、授权与出清。

---

## 10. 审阅、发布授权与拟 v4（v1.4-design.1 · 待实施）

[当前设计 §8～11](../.talking-us/20261213-1624-swarmbot-开发设计文档.md)、[接口 §10～11](api.md)。SQLite v3 → 拟 v4 保留 §8/9 的现有表和索引，仅增加 DB-06 的三列。DB-07 不再产生任何增量；不改历史运行记录，不补造技能证明。严禁外键。

### DB-05 · 检索事实、游标与定位

事实源 `swarm_group_messages`：seq INTEGER PRIMARY KEY AUTOINCREMENT 全局有洞，id TEXT UNIQUE NOT NULL；group_id、turn_id 非外键，必须显式联查。content_md 是可见消息正文，非快照的 1024 UTF-16 摘要；sender_name、created_at_ms 是原发言者和毫秒时间，run_id 可空。`swarm_groups.id` 与 `swarm_group_turns.id` 均为文本主键；前者只有 active/deleted，归档与软删除都不能进结果，不能凭 deleted 恢复。group.revision 不是永久访问票。当前只有独立实例单所有者，若引入多主体，必须先把允许群关系加入所有查询再开放。

用 `storage.rs:3277–3295` 的只读、query_only、busy_timeout 200 ms 连接。一个可见搜索会话在同一后台线程复用一个连接、缓存参数化语句；每片独立读事务，不跨帧等待。先按实际记录取至多 256 行，**不是**取 256 次命中。下例只在受信模块内产生行；不可见或失配的记录只推进内部 seq，其余字段为 NULL，不得进入匹配器、诊断或前端。

```sql
SELECT m.seq,
       CASE WHEN t.id IS NOT NULL THEN m.id END,
       CASE WHEN t.id IS NOT NULL THEN g.id END,
       CASE WHEN t.id IS NOT NULL THEN t.id END,
       CASE WHEN t.id IS NOT NULL THEN g.name END,
       CASE WHEN t.id IS NOT NULL THEN m.sender_name END,
       CASE WHEN t.id IS NOT NULL THEN m.created_at_ms END,
       CASE WHEN t.id IS NOT NULL THEN m.run_id END,
       CASE WHEN t.id IS NOT NULL THEN m.content_md END
FROM swarm_group_messages m
LEFT JOIN swarm_groups g ON g.id=m.group_id AND g.status='active'
LEFT JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=g.id
WHERE m.seq<=:upper
ORDER BY m.seq DESC LIMIT 256;
```

- 首片 upper=i64::MAX；首条实际 seq 为本次高水位。首行后只向下查，洞由 B-tree 跳过。每处理完一行（含未命中、被排除）才记 `upper=seq−1`；本行命中先把条目加入同一增量。读到页满、256 行、累计 1 MiB 正文字节或约 20 ms 的首个边界即归还执行权，允许单行完成后越过软预算。**仅**自然 EOF 且本批 <256 行或 upper=0 才 complete；恰好 256 行末尾允许再探一次。不能按末个命中、猜测的片尾或刚拉取未处理的行推进。
- Rust 在授权行上用 `row.get_ref` 借用 UTF-8，按查询复用 `memchr::memmem::Finder`（Cargo.lock:1742 已锁 2.8.4，拟显式声明直接依赖）；trim 后空串双端短路。大小写、内空格、标点、中文按字节原样，首个命中返回零起点半开范围；每消息一条，SHA-256 只算命中正文，片段前后各 ≤48 标量，命中展示亦最多 96 标量，长词范围不截断。禁止将整片全文收进 Vec。监测单行峰值；解码异常或资源不足报未完成而非跳过。此方案不依赖分词、不为每条消息重复建立模式表。
- 每行及让出前检查取消；SQLite progress_handler 只读原子标志，不能在回调重入连接。中断、忙、I/O 错误先销毁 rows/statement、结束事务、移除 handler；未交付的增量连游标一起丢弃。保留上次已交付边界供同词重试；同代页面按 key 去重。主动换词销毁整个旧会话。空片不报告无结果。提交后的新行、已扫位置原位变化需显式刷新纳入，不承诺多片同一时刻。
- 已收集页显示前在新快照做以下批量复核（示意两项，生产 1～100 个占位符，只拼占位，不拼值）。按 seq 映射，再比群、轮、消息 id、正文摘要和命中范围，更新展示元数据，缺行遮蔽。归档、删群、失权或来源消息改变不沿用旧片段。主窗口不接收未授权 seq、原始扫描边界或未命中正文。

```sql
SELECT m.seq,m.id,m.group_id,m.turn_id,m.run_id,g.name,m.sender_name,m.created_at_ms,m.content_md
FROM swarm_group_messages m CROSS JOIN swarm_groups g CROSS JOIN swarm_group_turns t
WHERE m.seq IN (?1,?2) AND g.id=m.group_id AND g.status='active'
  AND t.id=m.turn_id AND t.group_id=g.id;
```

```sql
SELECT m.content_md,m.run_id,g.revision,m.sender_name,m.created_at_ms
FROM swarm_group_messages m JOIN swarm_groups g ON g.id=m.group_id
JOIN swarm_group_turns t ON t.id=m.turn_id AND t.group_id=g.id
WHERE m.seq=:seq AND m.id=:id AND m.group_id=:groupId AND m.turn_id=:turnId AND g.status='active';

SELECT seq,id,turn_id FROM swarm_group_messages WHERE group_id=:groupId AND seq<:seq ORDER BY seq DESC LIMIT 12;
```

点击定位在同一短事务核 active、完整 key、bodySha、仍含原词且范围相同；读原轮、锚点、前后文（后侧改 >、ASC，实际投影按 history::FIELDS 取必要摘要，不取附件正文），按 seq 升序拼接。不嵌套 BEGIN，不滚动翻页；后续块开新事务并重验。派发用 UNIQUE(turn_id,plan_order)，运行用 idx_turn_runs_turn_root 的 (turn_id,root_run_id,run_id) 键集；旧 `load_runs_for_turn` 按 created_at_ms 排序有临时树，定位首帧只取锚点所需，按需批取其余后按原展示序归位。禁止把附件预览、telemetry_json、工件、个人文件或运行私有日志接入检索。

### DB-06 · 补丁、原始身份与确认

`swarm_turn_runs.run_id` 主键；重试共享 dispatch_id 但 slot_epoch 递增，不能 `GROUP BY dispatch_id`。dispatches.id 主键；`idx_progress_per_run(group_id,run_id) WHERE run_id IS NOT NULL AND msg_kind='progress'` 唯一，仅能用作进展锚点。先验当前群与 turn 的归属；以下批量读取的形状保留旧尝试，无锚点不伪造。生产再限定 runIds 或按 (root_run_id,run_id) 键集分批、每批 ≤20，并投影终态和出清证据。历史显示与当前可申请资格分两次判定。

```sql
SELECT r.run_id,r.slot_epoch,m.seq,d.model_key,m.sender_model
FROM swarm_turn_runs r JOIN swarm_turn_dispatches d ON d.id=r.dispatch_id AND d.turn_id=r.turn_id
LEFT JOIN swarm_group_messages m ON m.group_id=:groupId AND m.turn_id=r.turn_id AND m.run_id=r.run_id AND m.msg_kind='progress'
WHERE r.turn_id=:turnId ORDER BY r.root_run_id,r.run_id;
```

- 私有 `.swarmbot-workspaces/<runId>/` 中 manifest.json 的 `entries[i]` 给相对路径、父目录和旧文件身份、base_sha256/work_sha256； `base-i/work-i` 为版本，null 摘要表示该侧不存在。`report.changed_paths` 和 `changes.patch` 必须能由同一清单重建并逐字节核对。原 report 与后续发布收据分列。审批使用原 patchId 和 sha256，不用 UI 统计。无持久清理证据时按“工件不可用”，不以 ENOENT 推断清理或零变化。增加 `artifact.gc` 成功审计只记已核实删除的运行 ID；新无改动结果在终态事务写 `artifact.noChanges` 成功审计（target_type=run，target_id=runId），按目标索引批读；不向 deny_unknown_fields 的 RunReceipt 硬塞字段，不解析旧自然语言。
- **两种身份。** `swarm_export_previews.patch_id` 主键，工作区等于 runId，generated=1；turn_id、进展 anchor、root、identity（dev/inode）、binding（路径+身份摘要）、target（冻结授权路径序列化值）、sha256 连同类型必须精确相同，冲突读回比对，禁止 DO NOTHING 后盲信成功。仅 prepare 可登记，进展卡 patch_ref=`epoch:patchId`，不得覆盖另一授权代次。binding_epoch 是最近创建/重绑/恢复的审计 id（artifacts.rs:72），不是 binding、group.revision 或取消代次。原 v3 的 target 不等于要写的 changedPaths。
- **封存。** 新工作区原件在执行所有者生成后，将 manifest 原始字节摘要、补丁摘要和原始状态写入既有 swarm_artifact_intents.intent_json 的可选 seal（run_id 与 binding 同时 CAS）；先持久化再允许自动交换或返回独立提案。自动发布以准备时清单封存，最终结果另看收据；失败后若清单变更须由同一活跃生成者重验、更新 seal，崩溃失配保留待核实。终态落库、移除意图时同事务写 `artifact.sealed` 审计（target_type=run，target_id=runId），重启核对必须有对应生成证据，不能拿恢复时第一次读到的可变文件反向作证。无补丁走 noChanges 或不可用。自动成功以匹配的 published.json 与账本为准，不能把发布前 manifest 的 unknown 当原结论。旧 v3 保留原私有根信任边界：重建原件、当前授权与既有预览/收据交叉核对，不补造历史封存，也不声称能防同 UID 篡改整个数据根。
- **确认票。** 每主体、实例、patch 最多一张，随机 UUID，仅写者内存，合计最多 32 张，单调时钟 5 分钟失效。绑定 API-23 的 RunKey、锚点、目录和授权代次、取消代次、运行证据、原件版本、整份有序 changedPaths、冻结 scope、有效策略和预算、本人及所有受检路径（含未改门禁依赖）的父身份、存在位、文件身份、变化戳与字节摘要。用版本化定序、长度前缀编码算 review_digest，纳入票的单向指纹；不存原票、正文或完整路径副本。票带准备时预期前序 apply_seq（无行=首次）；取消、替换、过期或重启不可再授权。
- **业务键。** `swarm_patch_applies` 主键 id；UNIQUE(turn_id,actor_id,client_apply_id)，client_apply_id=patchId；idx_patch_live_or_applied 对 queued/starting/applied/unknown 的 (turn_id,patch_ref) 唯一。v4 工作区首行 id 由服务生成，requestId 仅关联审计。按业务键先查，再比群、原轮、run、锚点、类型及原件 SHA；异参拒绝。按 patch_ref 单列既非唯一也无充分索引，不可沿用 delivery.rs:38–50 的单列结算。Markdown 和历史行使用下列缺省值，不能把缺省当成新许可。

```sql
ALTER TABLE swarm_patch_applies ADD COLUMN apply_seq INTEGER NOT NULL DEFAULT 0;
ALTER TABLE swarm_patch_applies ADD COLUMN review_digest TEXT;
ALTER TABLE swarm_patch_applies ADD COLUMN publish_granted INTEGER NOT NULL DEFAULT 0;
```

| 状态与竞争点 | 唯一允许的操作 |
|---|---|
| 未登记 → starting | IMMEDIATE 短事务内核当前权限与原预览，核同目录无其它占用，插入 apply_seq=1、64 位 review_digest、publish_granted=0、captured_epoch 和 accepted 审计，一起提交。抢占失败只查原键，票一次性消费。 |
| rejected → starting | 必须核实上次零副作用或完整撤销且无未决日志；重新申请、人工再确认。仅同业务键、同原件、旧 seq、旧 rejected 匹配时 CAS，seq+1，更新摘要/取消代次，清旧错、许可归零。v3 历史 rejected 也须先核实；不能靠旧 confirm 触发。 |
| starting / 0 → starting / 1 | 备妥未交换，最终复核只排除**自己这一次**的占用，不能直接复用会拒绝自身的 check_root。短事务 CAS 与许可审计提交后才允许第一次交换；同根其它意图、手动与 Markdown 未决均拦截。无法确认提交即不发新许可。 |
| starting → applied / rejected / unknown | 结算及审计、群修订同一事务。applied 要有本次许可和匹配的持久收据；明确无写或已完整撤销才 rejected；其余 unknown。任一迟到回调只按原尝试核账，不得更改新尝试。 |
| 已完成或未知 | applied 仅回原回执；queued/starting/unknown 只查。unknown 仅凭匹配的独立证据补账，不能退回 starting。无行也非未送达证明。 |

所有许可/结算 UPDATE 绑定 `turn_id,actor_id,client_apply_id,id,apply_seq,review_digest,expected_sha256,旧 status,旧 publish_granted` 及所需代次；影响恰好 1 行才成功。审计带持久行 id、seq、requestId 和短码。拒绝或重复不得伪造成功审计。最终许可例：

```sql
UPDATE swarm_patch_applies SET publish_granted=1,updated_at_ms=:now
WHERE turn_id=:turn AND actor_id=:actor AND client_apply_id=:patch
  AND id=:id AND apply_seq=:n AND review_digest=:digest
  AND patch_ref=:patch AND expected_sha256=:sha AND captured_epoch=:epoch
  AND status='starting' AND publish_granted=0;
```

**崩溃恢复。** 新手动工作区 pending 与 published.json 扩展相同的 `{applyId,applySeq,reviewDigest}`，同文件原子落盘；区分自动、Markdown 和旧版解码，禁止新写回落旧格式。先对照原目录、根身份、原件、精确路径集合、前后摘要、许可与上述元组，再清 pending；同步改造 locked、receipt、reconcile 和 GC 的识别。v4 手动 starting/0 仅在旧进程已退出、无日志/收据/交换、许可确未提交时可证拒绝；starting/1 缺证、元组不齐、孤立记录、矛盾或回滚未证一律冻结根；有匹配成功证据只补账。旧行 seq=0 **不能**由 granted=0 推断未写。启动按状态批读未决（维护窗口，不在点击链上），用左联识别缺预览/失配，不静默漏掉；根归属不可还原则暂停相关发布直到核清。保留活跃、可应用、在途、未知、异常链接及待对账的整树；只回收确认归属且过窗的私有副本，不回收用户文件。

### DB-07 · 已撤销（D-16）

ponytail 为普通自选 Skill，不增加运行策略列、准入触发器、凭据表、任务分类或逐次核验记录。应用不得因旧轮没有技能记录而拒绝操作。所有真实发起仍须核验当前主体、作用域、执行许可、开销和取消代次；每个新尝试按 DB-10～12 记录运行和结果，整份写回按 DB-06 单独核准。未发布的旧草案不得作为迁移输入，若遇同号异构库只读保护，不删除表或用户数据。

### DB-08 · 审计、迁移与性能核验

- 复用 `swarm_audit_logs` 的 request_id、actor_source/user、action、target_type/id、outcome、error_code、at_ms 和受限 summary_json。prepare、confirm、权限变更、运行准入、授权放行/拒绝/未知与对账关联操作和终态；同事务写失败不开新许可。已发布而结算失败只补账。只读路径不为打点启动写者：本机进程内诊断环最多 128 条，记录文件/变更/Git/查找/定位/安装核验的时间、操作、主体类别、短码、耗时及数量，不记路径、正文、关键词、命中片段、凭据或原始 RPC；重启即清。只有本机所有者在设置诊断查看，写操作按已有 target/time 索引回查；只读诊断不是持久审计。
- **拟 v4，未在业务库执行。** 维护期先停旧写者、对账并备份私有根与 WAL，验证可还原。独占写锁后 `Storage::migrate` 核原链连续、名称、既有表列/索引；无库先建 v1，再按 current=1/2 原顺序补至 v3；原始 current 在 1..3 才于同一 IMMEDIATE 事务执行 DB-06 三列增量并登记 `schema_migrations(4,'v4_patch_review',now_ms)`。已为 4 只验不重建。核 12 表（不含 sqlite_*）、触发器、主键、唯一、默认值、零外键与完整性。同名异常、跳号、未来版、锁冲突拒写回滚。新增列用常量默认值，不逐条重写旧记录；大库初次锁持有和校验耗时另测。同步 src/lib.rs:18、storage.rs:896–964、诊断、tests/v05_contracts.rs:123–160（单独验 v4 时拒 5，完整 v5 拒 6）。首屏不迁移。
- v3 只读浏览兼容，查询不要引用 v4 新列；v4 不允许旧守护进程接管。不混用不同版本 UI、引擎和写者。退回前停新派发，保留新根和全部未决证据，在独立路径还原已核验旧快照；有新增业务或未决发布先对账，不回滚用户工作区，不自动恢复写入，不删个人 Skill。升级与恢复均待隔离实测。
- **证据边界**：旧设计的空库结果只适用于当时拟议的结构。本版移除未实施的技能依赖，当前空库结构验证见 §11 DB-12。DB-05 检索及 DB-06 发布仍需按 CASE-33/38/40/44 检查代表性规模和并发；不得把空库索引选择当作真实吞吐。

## 手动补丁恢复增量（0.8 Iced，未改表）

`starting/unknown` 只在补丁、目录、权限范围与发布凭证相符时按原操作 ID 补记 applied 和一笔 ok 审计。不拿事后用户文件的内容当成回执；不由恢复流程重新执行补丁。清单在发布前生成，不得自称 merged；变更列表须与各项前后摘要差异一致。published.json 的 ID、摘要、完整变更路径必须与原件一致且无冲突。同属获准范围不能证明路径相同。不补写历史上已结算的行。

## 9. 真实执行账本与恢复证据

- 成功成员的回答模型取自 `swarm_group_messages.sender_model`。载入选定轮次时，以群、轮、run_id 和 `msg_kind='progress'` 左连接唯一进度记录（`idx_progress_per_run`），不依赖最近一页。无回答的运行仍保留，不能借用同一派发其他代次的模型或当前 Bot 配置。消息、运行、Markdown 统一过滤空白值；不回填历史数据，不新增迁移。
- Peer 回程按持久前序运行核实成功和结算状态，再检查来源、原调用者和授权边。取消、未知和未出清不能补作成功。可恢复判定看当前槽的实际错误类别，不能单看 `slot_epoch > 1`。
- 退避实测：backoff37 在失败后重新入队、强杀宿主再启动，首槽失败收据结束于 1797087642847 ms，第二槽创建于 1797087647857 ms，相差 5010 ms，沿用同一根并返回 OK。后续 backoff41 首次即成功，不计作退避复验。版本按 `schema_migrations` 读回，不取 SQLite 的 `user_version`。

沿用 SQLite v3，不新增外键、共享数据库或登录凭据字段。本节补充第 8 节；只有冻结配置启用真实模式的轮次才使用下述执行语义。

- `swarm_group_turns.config_snapshot_json` 的 mode 为 `codex_subscription`。team 冻结成员配置、授权代次及深度；artifacts 含目录身份、绑定代次、可写者及可选 scope；提交正文、附件和对比从 input_snapshot_json 读取。组员历史显示与当前执行许可分开判断。实际调用、回程、替换、应用补丁均受实时权限限制。
- `swarm_turn_dispatches` 中对比分支 model_key 为 `codex:<模型名>`。plan_item_id 的 `peer:` / `back:` 关联前序运行；进度消息 telemetry_json 保存模型、Token 和必要交接。等待时父任务释放执行槽；重试仍使用同一 dispatch，新增运行保留 root_run_id，slot_epoch 递增，原收据不可覆盖。传输失败退避从上一份终态收据 finishedAtMs 起算 5000 ms，领取前和事务内各检查一次。
- `swarm_artifact_intents` 按目录身份排他。无实际编辑不留意图。staging=true 且 not_sent=true 表示尚未向独立引擎投递；not_sent=false 不能用空 DAG 推断未启动。独立 cow.db / cow.sock / sandboxes 均位于同一私有实例；按根、槽、epoch、隔离模式、终态及进程消失核验，不能用 Codex 的 tree_exited 代替。
- 私有暂存完成并复核权限后才结束 staging。重启仅核对匹配的清单、发布凭证、停止编号和出清收据；缺证保留意图，补证只补账。Stopped 清单不能解释为合并成功。`swarm_export_previews` 与 `swarm_patch_applies` 沿用绑定代次、SHA 和原运行标识；重启重复确认不重复覆盖。失效导出按当前绑定代次识别，目录解绑后再绑定也不会复活旧授权。

## 8. v0.8.0 数据增量与恢复

数据在 ~/Library/Application Support/SwarmBot。原 v1 群、轮、消息、派发、运行与审计表继续使用。独占写者将 v1 经 v2（v2_artifact_intents）升级到 v3（v3_export_receipts，12 表，零外键）。DDL 与版本在一个事务里提交，同名冲突回滚，不允许旧写者接管。新增 swarm_artifact_intents(binding TEXT PRIMARY KEY, run_id TEXT UNIQUE, intent_json TEXT)，三列均非空，无外键；不支持旧执行器接管存在写许可的库。只读空态不建库。库文件与私有 socket 0600，根 0700。

手动预览通过 swarm_export_previews 保存补丁、所属轮、消息锚点、目录、设备/inode、绑定哈希、目标、SHA-256 和是否复用成员工件；确认以补丁 UUID 为 client_apply_id，在 swarm_patch_applies 登记 starting 和受理审计，组修订同步更新。文件落地后，将 applied 与成功审计原子提交。重启按原目录和私有 published.json 补账；证据不足记 unknown，冻结对应根，绝不重放。过窗清理也核验普通导出和失效预览；当前未应用补丁、未知和异常现场不清。

成员交付在树退出后取得发布许可：复查群绑定、Bot 授权代次、执行及取消代次，先在短事务记录目录设备与 inode、run_id（即补丁 UUID）、目标和已验证的运行/退出证据。私有工件和文件发布在数据库锁之外；确认结果与删除许可同事务。重启仅根据对应清单及已落地收据对账，不重写文件。无法确认的根禁止继续交付；已进入未知的轮不因迟到事实复活。归档、软删除由同事务 group.* 审计区分，不能只凭 deleted 推断可恢复。消息 attachments_json 对应冻结输入和请求哈希，摘要不回传文件预览。

bots.json 和 bot-details.json 为独立助手配置；bot-write-epochs.json 先持久递增再收紧写权限，不因恢复权限回退。workbench.json 与 schedules.json 属于个人工作台，群历史不混入。清理不删 SQLite 会话历史，不遍历用户工作区；保留未出清、未知、保留窗口和异常链接。备份须先停写并完整保留数据根、WAL 和私有工件，不能只拷贝主库。

> 下方为原设计与历史切片。现行范围以本节和最终验收清单为准。

---

> **当前状态：最小 Rust 执行账本已本地落地（隔离验证通过，未建生产库、未提交部署）。** §1–§6 保留 v0.4-design 目标基线；`src/storage.rs` 已实现 §2 + §7.1 合并后的 `v1_iced_exec_chain` 首次建库迁移（10 表零外键、`rusqlite 0.35.0` / SQLite `3.49.1`、WAL、`synchronous=FULL`、`foreign_keys=OFF`），仅在隔离临时数据根验证，不对用户默认目录或历史库执行写入。

## 1. 现行外部只读基线与隔离

| 数据 | 权威来源与边界 |
|---|---|
| AionCore 的 `aionui-backend.db` | AionCore `503a8719`，`aionui-app/src/config.rs:70–71`。禁止直连、写入、共用锁或复制其会话状态；仅消费受支持的认证/通道接口。 |
| ZeroGrok 的 `zerogrokd.db` | ZeroGrok `3dd6d4a6`（包版本 v0.1.6）`engine/crates/zerogrok-store/src/schema.rs`：WAL、零外键；既有 `kv_state`、`bots`、`bot_runs`、`task_contracts`、`task_slots`、`dependency_mailbox`、`run_events`。复用独立实例和官方 RPC；SwarmBot 不直写。当前版本并不提供本设计的轮次级桥接收据与围栏强保证。 |
| ZeroGrok 的 JSON 存储 | `src/store/bot-store.ts`：独立 `bots.json`、`runs.json`、`settings.json`、`ui-prefs.json` 与 `.store.lock`；保留既有死锁接管/等待和原子替换。默认保留 500 条运行记录（可配 20–5000，整树淘汰）。SwarmBot 的历史摘要、轮次/运行归属不会因运行库 GC 一并删除。 |
| 原 Antigravity 数据 | 原插件安装与数据两棵目录绝对只读。只从原 `bots.json` 或用户选定的导出读入，不调用原目录 BotStore，不读原 `settings.json`，不检查其启用状态。 |

- 默认目录 `~/Library/Application Support/SwarmBot/swarm-data/`；`SWARMBOT_DATA_DIR` 只用于明确选择的隔离环境。启动前解析最近已存在的父目录和真实目标路径，拒绝指向/包住任一原插件保护目录、其子目录和任何重叠路径；拒绝数据根至目标的符号链接及关键文件别名；同一根只允许一个写入宿主。目标缺失时只在验证通过的应用自有路径创建。打开后核对文件类型与实际身份；不得依靠字符串前缀判断。
- 独立 `swarm.db`（含 WAL/SHM）、`zerogrok/` 下 JSON、守护进程库/socket、沙箱和产物互不借用原目录。根目录 `0700`，配置、数据库、锁与运行产物 `0600`（可执行安装产物另计）。这些权限不区分同 UID 进程；执行隔离见 [项目注意事项 §3](project-notes.md#3-隔离与运行红线)。
- macOS 长 UDS 路径使用上游已存在的 UID 私有短路径及 `.addr` 指针机制（`zerogrokd/src/main.rs:69–88`）；不得改为开放端口，也不得把主机密钥写入供子进程读取的发现文件。

## 2. 拟建 Schema（九张业务表 + 一张迁移表，零外键）

数据访问统一由 SwarmBot 单写入宿主负责。字段时间用 UTC epoch ms；ID 为服务端 UUID，外部 `client_*` 键按 API 验证，不直接当文件名。SQLite 关联一致性由服务事务保证。JSON 由服务按版本和类型解析；禁止将宿主、Provider 或桥接凭据写入群库和审计，不存未脱敏的原始工具日志；用户业务正文与引用按本机私有数据保护。以下 `busy_timeout` 是写锁快速失败上限，不是接口端到端承诺。SQLite 驱动采用底座的 `better-sqlite3`，按锁文件和打包产物确定精确版本；`^12.4.1` 是依赖范围。

```sql
PRAGMA journal_mode = WAL;
PRAGMA synchronous = FULL;
PRAGMA busy_timeout = 100;
PRAGMA temp_store = MEMORY;
PRAGMA foreign_keys = OFF;

CREATE TABLE schema_migrations (
  version       INTEGER PRIMARY KEY CHECK (version > 0), -- 迁移版本号
  name          TEXT NOT NULL,                           -- 迁移名称
  applied_at_ms INTEGER NOT NULL                        -- 完成时间
) WITHOUT ROWID;

CREATE TABLE swarm_groups (
  id                          TEXT NOT NULL PRIMARY KEY,                    -- 群组 ID
  name                        TEXT NOT NULL,                                -- 群名：trim 后 1..80 UTF-16 单元
  workspace_dir               TEXT,                                         -- 可选授权真实工作区（本机路径）
  workspace_identity          TEXT,                                         -- 主机验证的卷/目录身份；解绑时与路径同清
  coordinator_bot_id          TEXT NOT NULL,                                -- 群主 Bot ID；不另存一条群主成员记录
  default_multi_model_enabled INTEGER NOT NULL DEFAULT 0 CHECK (default_multi_model_enabled IN (0,1)), -- 仅 UI 建议
  im_bound_channel            TEXT,                                         -- 可信渠道绑定键；PEND-01 前始终 NULL
  status                      TEXT NOT NULL DEFAULT 'active' CHECK (status IN ('active','deleted')),
  revision                    INTEGER NOT NULL DEFAULT 0 CHECK (revision >= 0), -- 群投影版本
  last_read_seq               INTEGER NOT NULL DEFAULT 0 CHECK (last_read_seq >= 0), -- 单所有者共享读标记
  created_at_ms               INTEGER NOT NULL,
  updated_at_ms               INTEGER NOT NULL,                             -- 群资料/排序时间，非每条遥测刷新
  deleted_at_ms               INTEGER,
  CHECK ((workspace_dir IS NULL) = (workspace_identity IS NULL)),
  CHECK ((status='active' AND deleted_at_ms IS NULL)
      OR (status='deleted' AND deleted_at_ms IS NOT NULL AND im_bound_channel IS NULL))
);
CREATE INDEX idx_groups_status_updated ON swarm_groups(status, updated_at_ms DESC, id DESC);
CREATE INDEX idx_groups_active_coordinator ON swarm_groups(coordinator_bot_id) WHERE status='active';
CREATE UNIQUE INDEX idx_groups_active_channel ON swarm_groups(im_bound_channel)
  WHERE status='active' AND im_bound_channel IS NOT NULL;

CREATE TABLE swarm_group_members (
  group_id      TEXT NOT NULL,                   -- 群组 ID
  bot_id        TEXT NOT NULL,                   -- 专职成员 ID（不含群主）
  display_order INTEGER NOT NULL CHECK (display_order >= 0),
  added_at_ms   INTEGER NOT NULL,
  PRIMARY KEY (group_id, bot_id),
  UNIQUE (group_id, display_order)
) WITHOUT ROWID;
CREATE INDEX idx_group_members_bot ON swarm_group_members(bot_id, group_id);

CREATE TABLE swarm_group_turns (
  id                   TEXT NOT NULL PRIMARY KEY,                           -- 轮次 ID
  group_id             TEXT NOT NULL,                                       -- 群组 ID
  execution_id         TEXT NOT NULL UNIQUE,                                -- 本轮唯一 ZeroGrok conversationId
  actor_id             TEXT NOT NULL,                                       -- 服务端验证所得主体
  client_message_id    TEXT NOT NULL,                                       -- 客户端重投标识
  request_sha256       TEXT NOT NULL CHECK (length(request_sha256)=64),      -- 规范化输入摘要（不存凭据）
  source               TEXT NOT NULL CHECK (source IN ('desktop','webui','im')),
  trigger_mode         TEXT NOT NULL CHECK (trigger_mode IN ('coordinator','mention')),
  input_snapshot_json  TEXT NOT NULL,                                       -- 文本、附件引用、点名、comparison；版本化
  config_snapshot_json TEXT NOT NULL,                                       -- 工作区身份、Bots 执行配置、安全约束；版本化
  user_message_seq     INTEGER NOT NULL,                                    -- 受理时生成的用户气泡序号
  status               TEXT NOT NULL CHECK (status IN (
                         'pending','planning','running','verifying','recovering','waiting_user',
                         'stopping','stopped','completed','partial','failed'
                       )),
  cancel_epoch         INTEGER NOT NULL DEFAULT 0 CHECK (cancel_epoch >= 0),
  plan_json            TEXT,                                                -- 公开并已落盘的计划；单轮最多一份
  plan_message_seq     INTEGER,                                             -- 计划气泡；与 plan_json 同写
  summary_text         TEXT,                                                -- 交付摘要，不含原始工具日志
  error_code           TEXT,                                                -- 例如 OUTCOME_UNKNOWN / POLICY_REVOKED
  error_message        TEXT,                                                -- 用户可见脱敏提示
  started_at_ms        INTEGER NOT NULL,                                    -- 受理时间
  finished_at_ms       INTEGER,
  updated_at_ms        INTEGER NOT NULL,
  CHECK ((plan_json IS NULL) = (plan_message_seq IS NULL))
);
CREATE UNIQUE INDEX idx_turns_idempotency ON swarm_group_turns(group_id, actor_id, client_message_id);
CREATE INDEX idx_turns_group_started ON swarm_group_turns(group_id, started_at_ms DESC, id DESC);
CREATE INDEX idx_turns_active_status ON swarm_group_turns(status, group_id, id)
  WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping');

CREATE TABLE swarm_turn_dispatches (
  id                 TEXT NOT NULL PRIMARY KEY,                            -- 完成受理前分配的根派发 ID
  turn_id            TEXT NOT NULL,                                        -- 普通关联：所属轮次
  plan_order         INTEGER NOT NULL CHECK (plan_order >= 0),              -- ROOT 计划顺序（同轮唯一）
  root_bot_id        TEXT NOT NULL,                                        -- 根 Bot
  model_key          TEXT,                                                 -- 冻结模型选项；普通分支用快照主模型
  dispatch_state     TEXT NOT NULL CHECK (dispatch_state IN (
                       'queued','starting','accepted','settled','cancelled','unknown'
                     )),
  observed_epoch     INTEGER NOT NULL CHECK (observed_epoch >= 0),          -- 本次认领所见轮次取消代次
  receipt_id         TEXT,                                                 -- 守护进程可查询的派发账本关联；无凭据
  updated_at_ms      INTEGER NOT NULL,
  UNIQUE (turn_id, plan_order)
);
CREATE INDEX idx_dispatches_reconcile ON swarm_turn_dispatches(dispatch_state, turn_id, id);

CREATE TABLE swarm_turn_runs (
  run_id         TEXT NOT NULL PRIMARY KEY,                                -- 引擎 runId，含每个 root/子/换代记录
  turn_id        TEXT NOT NULL,
  dispatch_id    TEXT NOT NULL,                                            -- 归属根派发
  root_run_id    TEXT NOT NULL,                                            -- 引擎物理根 ID
  slot_id        TEXT,                                                     -- 无槽执行为 NULL
  slot_epoch     INTEGER CHECK (slot_epoch IS NULL OR slot_epoch >= 1),
  bot_id         TEXT NOT NULL,
  created_at_ms  INTEGER NOT NULL
);
CREATE INDEX idx_turn_runs_turn_root ON swarm_turn_runs(turn_id, root_run_id, run_id);

CREATE TABLE swarm_group_messages (
  seq                 INTEGER PRIMARY KEY AUTOINCREMENT,                  -- 全局消息顺序；不是新旧版本号
  id                  TEXT NOT NULL UNIQUE,
  group_id            TEXT NOT NULL,
  turn_id             TEXT NOT NULL,
  sender_type         TEXT NOT NULL CHECK (sender_type IN ('user','coordinator','member','system')),
  sender_bot_id       TEXT,
  sender_name         TEXT NOT NULL,
  sender_agent        TEXT,
  sender_model        TEXT,
  msg_kind            TEXT NOT NULL CHECK (msg_kind IN ('chat','plan','progress','handoff','summary','error','system')),
  content_md          TEXT NOT NULL DEFAULT '',                          -- Markdown；单条 <=32768 UTF-16 单元
  mentions_json       TEXT NOT NULL DEFAULT '[]',                        -- 已验证点名 ID
  attachments_json    TEXT NOT NULL DEFAULT '[]',                        -- 不透明引用，不是任意主机路径
  run_id              TEXT,
  root_run_id         TEXT,
  slot_id             TEXT,
  slot_epoch          INTEGER,
  merge_status        TEXT CHECK (merge_status IS NULL OR merge_status IN ('merged','conflict','gate_failed','skipped')),
  patch_ref           TEXT,                                             -- 受控产物引用；不得返回绝对路径
  telemetry_json      TEXT,                                             -- 精简 Token、步数及耗时
  failure_report_json TEXT,                                             -- 脱敏失败分类、原因、文件摘要及建议
  created_at_ms       INTEGER NOT NULL
);
CREATE INDEX idx_messages_group_seq ON swarm_group_messages(group_id, seq DESC);
CREATE INDEX idx_messages_turn_seq ON swarm_group_messages(turn_id, seq ASC);
CREATE INDEX idx_messages_run ON swarm_group_messages(group_id, run_id, seq DESC) WHERE run_id IS NOT NULL;
CREATE UNIQUE INDEX idx_progress_per_run ON swarm_group_messages(group_id, run_id)
  WHERE run_id IS NOT NULL AND msg_kind='progress';

CREATE TABLE swarm_patch_applies (
  id                TEXT NOT NULL PRIMARY KEY, -- 手动应用操作 ID；守护进程收据关联键
  turn_id           TEXT NOT NULL,
  patch_ref         TEXT NOT NULL,
  actor_id          TEXT NOT NULL,
  client_apply_id   TEXT NOT NULL,
  expected_sha256   TEXT NOT NULL CHECK (length(expected_sha256)=64),
  status            TEXT NOT NULL CHECK (status IN ('queued','starting','applied','rejected','unknown')),
  captured_epoch    INTEGER NOT NULL CHECK (captured_epoch >= 0),
  error_code        TEXT,
  updated_at_ms     INTEGER NOT NULL,
  UNIQUE (turn_id, actor_id, client_apply_id)
);
CREATE UNIQUE INDEX idx_patch_live_or_applied ON swarm_patch_applies(turn_id, patch_ref)
  WHERE status IN ('queued','starting','applied','unknown');

CREATE TABLE swarm_audit_logs (
  id           TEXT NOT NULL PRIMARY KEY,
  at_ms        INTEGER NOT NULL,
  actor_source TEXT NOT NULL CHECK (actor_source IN ('desktop','webui','im','system','unknown')),
  actor_user   TEXT NOT NULL,                                            -- 单所有者或可信委托/匿名归类
  request_id   TEXT NOT NULL,
  action       TEXT NOT NULL,
  target_type  TEXT NOT NULL,
  target_id    TEXT,
  outcome      TEXT NOT NULL CHECK (outcome IN ('accepted','ok','failed','denied','unknown')),
  error_code   TEXT,
  summary_json TEXT NOT NULL DEFAULT '{}'                                -- <=4 KiB 脱敏摘要
);
CREATE INDEX idx_audit_at ON swarm_audit_logs(at_ms DESC, id DESC);
CREATE INDEX idx_audit_target ON swarm_audit_logs(target_type, target_id, at_ms DESC, id DESC);

CREATE TABLE swarm_import_logs (
  id                     TEXT NOT NULL PRIMARY KEY,                      -- 批次 ID
  actor_id               TEXT NOT NULL,
  client_import_id       TEXT NOT NULL,                                  -- 按操作者去重，API-11 提供
  request_sha256         TEXT NOT NULL CHECK (length(request_sha256)=64),
  source_kind            TEXT NOT NULL CHECK (source_kind IN ('antigravity','selected_export')),
  source_sha256          TEXT NOT NULL CHECK (length(source_sha256)=64),    -- 原始只读字节摘要，不存绝对源路径
  before_sha256          TEXT,                                            -- 本地 bots.json 旧字节；不存在则 NULL
  after_sha256           TEXT NOT NULL,                                   -- 准备写入的本地完整字节摘要
  status                 TEXT NOT NULL CHECK (status IN ('prepared','applied','not_applied','unknown')),
  imported_count         INTEGER NOT NULL CHECK (imported_count >= 0),
  skipped_conflict_count INTEGER NOT NULL CHECK (skipped_conflict_count >= 0),
  skipped_invalid_count  INTEGER NOT NULL CHECK (skipped_invalid_count >= 0),
  detail_json            TEXT NOT NULL,                                   -- 仅 ID/名称和理由白名单
  created_at_ms          INTEGER NOT NULL,
  finished_at_ms         INTEGER,
  UNIQUE (actor_id, client_import_id)
);
CREATE INDEX idx_import_status ON swarm_import_logs(status, created_at_ms DESC);
```

### 2.1 关系、来源和生命周期

| 对象 | 写入所有者 / 约束 | 保留与安全 |
|---|---|---|
| `schema_migrations` | 迁移器，DDL 与版本记录同一事务 | 只增；不可静默回退 |
| 群与成员 | GroupService；1 群主 + 1..20 专职成员，群主仅在主表；Bot ID 必须存在，活跃群 ≤200；同事务替换成员、检查可用引用、更新版本；活跃群 `im_bound_channel` 唯一 | 软删保留后台追踪，解除渠道绑定，正常列表/详情不暴露；只清理 SwarmBot 自有垃圾，不删工作区 |
| 轮次与派发 | 轮次激活创建根派发列表；群主拆单的子节点归属于群主派发；比较分支按执行 ID、冻结任务/计划项标识、模型键维持独立稳定执行收据，既不会变成第二个群主，也不会重启后改用其它 Bot；想重跑单槽位沿原 `dispatch_id` 追加新 `run_id`/代次，绝不覆盖兄弟记录 | 发起时冻结配置/输入；`pending` 不等于未执行，必须看根派发账；原引擎历史 GC 后继续保留归属 |
| 轮次与消息 | 投影层；派发、验证、取消、热替换等可见变化同事务改业务记录、消息、`revision`；同 run 的进度每 250ms 合并 `UPDATE` | `seq` 只用作消息排序；历史不主动清除，避免 GC 后丢群聊和归属；只保留脱敏摘要 |
| 补丁应用 | API-15 单独记录客户端键、工件与执行收据；续接 DB-04，不重写原轮次终态 | 历史收据与轮次保留；工件按引擎窗口清理，收据不失效 |
| 审计与导入 | 授权入口和任务终止方；准入、成功、失败、拒绝与结果不明可按 requestId/目标追踪；批次汇总不是 BotStore 写入证明 | 审计同时满足最近 90 天与最新 5000 条；越过任一边界才清除，分批处理。导入日志不自动删；日志与 UI 不返回凭据、源完整路径或整份 Bot 配置 |

## 3. 关键事务、竞争与恢复

### DB-01 受理与执行收据（对应 API-05/06/08）

1. 已认证后按 `(group_id, actor_id, client_message_id)` 查重；同键同规范输入返回原受理标识和**当前**轮次状态，不重派；同键异请求返回 `409 IDEMPOTENCY_CONFLICT`。规范摘要只基于类型验证后的客户端输入（默认值按当时协议定义，不读取后来变更的群/Bot 状态重算）；媒体引用不能换成另一文件。首次受理在短写事务中验证活跃群和冻结配置版本、写用户消息与轮次及根意图、递增群版本、写受理审计。`input_snapshot_json` 冻结用户明确选择的唯一比较 `botId` 和模型配置键（无比较为 null），参与请求哈希；未点名时 `plan_json` 另持久化唯一归属该 Bot 的 `comparisonPlanItemId`，随公开计划和版本同事务落库。预检读 BotStore 须与配置写入使用同一进程串行入口或核对同一配置版本；SQLite 锁里不读 BotStore/网络。
2. 每个根先以短事务做 `queued → starting` 的条件转换，且获得轮次 `cancel_epoch`；提交后才向执行边界发送 `{ executionId, dispatchId, epoch }`。引擎须在启动外部 CLI 前可靠记录受理键，同键重查而非重新启动；最小探针未证明前**禁止开放实际发起**。成功绑定收据和所有运行身份后才把事件投影到群。
3. 重启时，在开写入口前比对 SQLite 与守护进程收据、运行/槽位状态。只有仍为 `queued` 而且从未允许跨进程发送的根可自动首发；`starting` 或 `accepted` 已有权威收据则补绑定或终态；缺失/冲突/状态不可判定置根 `unknown`、轮次 `waiting_user` + `OUTCOME_UNKNOWN`，**不自动重派，不宣告失败或完成**。有明确终态证据才写完结；用户看到已确认兄弟成果与不可确认项。日志、消息缺失本身不能证明未启动。
4. 急停写 `stopping` 和单次递增的 `cancel_epoch`，不得取消同群其它执行 ID；重复停止读回同一次状态，未启动根可直接撤销。停止意图针对引擎同一执行键幂等重投；启动后的停止与合并以执行边界围栏为准，详见设计 §4.3。未确认进程清理或合并结果时保留 `stopping` 并提示对账，禁止报 `stopped`、禁止换代。仅确认运行树收口且合并结果可解释后写 `stopped`。存储异常时，有已验证的轮次绑定才可走执行边界的挂起/停止，先在内存阻断本机派发并取得引擎收据；应用未能持久化时不报 SQLite 成功，重启优先按原执行 ID 对账。终态变更与汇总/审计一次短事务完成。

### DB-02 持久投影与读回（对应 API-04/07/17/18）

- 所有可见的群/消息/轮次/产物投影修改在同事务递增 `swarm_groups.revision`。服务提交后只广播版本通知，重连不依赖内存通知；API-17 在同一只读快照返回版本、选定轮次状态及指定可见消息的投影。旧 `seq` 内容更新也提高 `revision`。
- API-18 只接受属于该群的消息 `seq`，按 `max(old, seq)` 更新同一所有者读标记；匹配群与可见范围后执行。不以桌面/浏览器各自临时状态替代。消息序号、群版本用十进制字符串跨 JSON，数据库按 64 位整数比较。
- Bot 当前配置是未来轮次依据；轮次配置包括工作区真实路径+卷/目录身份，Bot ID、引擎、模型/附加模型、权限、启用、职责/系统提示、Peer/备援、Seatbelt、批准的 CLI 模板与非敏感参数或受控参数引用、附件对象身份、预算及写/禁改/客观门禁约束，均不含提供商凭据。自由填入或导入的命令/参数若不能按已批准策略识别，不进入可执行快照，只展示配置待检查。实时安全撤销（停用、禁写、收紧权限或撤销工作区授权）取冻结策略与实时 deny 的交集，明确提示，不迁入其他实时配置，不提权。保护活跃群引用与未收口快照中的 Bot 不被删除；拒绝后给受影响群/轮次清单。

### DB-03 导入的跨存储提交（对应 API-10/11）

按同一 BotStore 串行入口和独立数据根单写入锁：再次校验源字节及选中 ID，按当前目标文件计算冲突列表与旧/新字节摘要 → SQLite 写 `prepared`（含预期明细，未公开为成功）与受理审计 → 释放 SQLite 写锁、仍持有 BotStore 写串行权，按其标准临时文件+原子替换写**独立** `bots.json`（刷新文件/目录，目标卷能力待验）→ SQLite 更新 `applied` 与成功审计。若旧新字节一致（全跳过）则同一 SQLite 事务记录 `applied`，不写文件。

启动时在开放 BotStore 写前对账：目标摘要等于新值 → 补 `applied` 与审计；等于旧值（包括原先不存在）→ `not_applied`，允许用户使用同一批次 ID 显式重试，须重新校验来源与冲突，禁止自动写；不匹配两边 → `unknown`，冻结受影响 BotStore 写并提示诊断，禁止推断或回滚用户文件。重试要比对摘要；同键异选项返回冲突，已成功返回原批次而非重新取冲突数。

### DB-04 补丁应用收据（对应 API-15）

单独的用户确认操作，不复活原任务。按同一轮次、所有者与客户端键查原操作；同键不同工件或摘要拒绝。仅所属轮次已知场景、无活跃执行，且仍有合法独立工件时以当前取消代次创建 queued，同事务写审计。每个工件同时至多一个在途/未知/已应用记录；重复领取已应用工件返回原收据，不双写。运用与根派发相同的 queued → starting → 权威收据流程；通过原工作区的围栏（含当前授权和原冻结门禁）写入，进入跨文件提交前必须重新校验工件哈希和基线。只有明确未写入才可记 rejected 后用新 ID 再提交；恢复时未知判定为 unknown 并阻止该工作区继续写入，不能因重试直接应用。状态与群 revision、审计同步；收据保留，工件 GC 后也能用原客户端键查回原结果。

## 4. 容量与高频 SQL

- 群名 trim 后 1..80 UTF-16 单元，最多 200 活跃群，同群至多 20 个专职成员；依赖现有成员配置上限与首屏有界加载，属于 P-02 工程阈值，不是假定基准性能。消息正文 ≤32768 UTF-16 单元、附件引用 ≤10；API 同时设 UTF-8 载荷上限。群消息默认 50、最多 100 条每页；群历史不设静默淘汰，超出产品保留约定时须另做容量评估。
- 导入源上限 2 MiB、500 条；应用时短 SQLite 事务，只锁 BotStore 写入口，不阻塞读 UI。群/审计清理和历史分页均需 bounded 操作；`busy_timeout` 超预算及时回 `503 STORAGE_BUSY`，使用原幂等键读回或重试。

```sql
-- Q1a：消息首屏
SELECT seq, id, turn_id, sender_type, msg_kind, content_md
FROM swarm_group_messages WHERE group_id = ? ORDER BY seq DESC LIMIT ?;
-- Q1b：消息向上翻
SELECT seq, id, turn_id, sender_type, msg_kind, content_md
FROM swarm_group_messages WHERE group_id = ? AND seq < ? ORDER BY seq DESC LIMIT ?;
-- Q1c：消息向后补齐（仅追加发现，不替代 API-17 的快照）
SELECT seq, id, turn_id, sender_type, msg_kind, content_md
FROM swarm_group_messages WHERE group_id = ? AND seq > ? ORDER BY seq ASC LIMIT ?;
-- Q2：轮次去重
SELECT id, status, user_message_seq, request_sha256
FROM swarm_group_turns WHERE group_id = ? AND actor_id = ? AND client_message_id = ?;
-- Q3：启动对账
SELECT id, execution_id, status, cancel_epoch FROM swarm_group_turns
WHERE status IN ('pending','planning','running','verifying','recovering','waiting_user','stopping');
-- Q4a：审计首页（有界索引顺序读，并非预期 SEARCH）
SELECT id, at_ms, action, outcome FROM swarm_audit_logs ORDER BY at_ms DESC, id DESC LIMIT ?;
-- Q4b：审计续页
SELECT id, at_ms, action, outcome FROM swarm_audit_logs
WHERE (at_ms,id) < (?,?) ORDER BY at_ms DESC, id DESC LIMIT ?;
-- Q5：核对运行归属；使用主键查找，同时按轮次验证
SELECT run_id, dispatch_id, root_run_id, slot_id, slot_epoch
FROM swarm_turn_runs WHERE run_id = ? AND turn_id = ?;
```

预期：Q1a/b/c 使用 `idx_messages_group_seq`，续页包含 `seq` 范围；Q2 使用 `idx_turns_idempotency` 的三列等值，不称为 O(1)；Q3 使用活跃状态部分索引；Q4a 可为按有序索引的有界 `SCAN`，Q4b 必须按二元组范围 `SEARCH`；Q5 按 `run_id` 主键。不得把 `(? IS NULL OR ...)` 拼回续页查询。SQLite 小空库计划不等于目标应用 P95，目标原生驱动带数据量需在批准后单独验证。

## 5. 迁移、备份与回退

- 新安装迁移 1：持单实例写入锁，应用 §2 DDL 与 `schema_migrations` 记录，确认 SQLite 配置实际生效，再开写入口；失败整批回滚并诊断，禁止用 `IF NOT EXISTS` 掩盖同名结构差异。出现高于支持版本的结构时拒绝写，不尝试启动旧 worker。
- 应用升级前用 SQLite 在线备份或停止并完成 checkpoint 后按应用目录备份；不得只复制运行中的主库而遗漏 WAL；同时保存 BotStore 数据及与之匹配的引擎状态。恢复先只读验证结构、导入批次、未收口轮次和抽样历史，核对完才开写，不能用代码回退替代数据恢复。原插件不在备份/回退写入范围。清理仅限独立目录内已确认非活跃且不在保留窗口的附属文件；未知轮次/冲突现场默认不删。

## 6. 验证记录与后续门禁

- **机制探针（本轮通过）**：Python SQLite 3.53.3 的 `:memory:` 空库建 10 张目标表（含迁移表），验证零外键、非空主键、两个部分唯一索引及 Q1–Q5 的 8 个查询分支；Q1b/c 和 Q4b 为范围 `SEARCH`，Q4a 为有界索引 `SCAN`。未插入业务数据；内存库不证明实际文件 WAL、事务耐久性或应用已迁移。
- **目标 Electron 空库（V-01 子项通过）**：2026-12-11 从 arm64 `.app` 内以 Electron 37.10.3 / ABI 136 加载定向重建后的 better-sqlite3 12.8.0 / SQLite 3.51.3，复跑相同空库 DDL 与全部 8 个查询分支，结果一致；未写入业务数据。不代表工作区已部署、真实文件 WAL 或性能已通过，制品与命令见项目注意事项 §4.1。
- **待目标实测**：实际文件配置、代表性数据规模下的查询时延、写争用/断点/异常重启/双状态库对账、批次文件替换与围栏，见 [CASE-08/13/14/15/18/20](features-and-regressions.md#3-定向验证与回归用例矩阵)；待许可项不得自行跑真实导入、真实 CLI 或故障注入。

## 7. Iced 执行账本（最小 Rust 建库与恢复已实现，容量与产品迁移待验）

本节对应 [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md)。**v1 实装基线（`src/storage.rs`，本地未提交）**：采用 `rusqlite 0.35.0`（`bundled` SQLite **`3.49.1`**），合并 §2 与 §7.1 形成 `schema_migrations` version `1`（`v1_iced_exec_chain`，10 表、20 索引、0 外键）；强制校验高版本 `>1` 拒写（`SCHEMA_VERSION_UNSUPPORTED`）与缺失迁移表拒写（`SCHEMA_MISMATCH`）。数据根强制 `0700`、数据库/锁/socket/运行产物 `0600`、`flock` 单写入锁，并同时基于 `HOME` 与 `getpwuid` 拒绝与原插件保护目录重叠及任意非系统中间/目标/WAL 符号链接。

**窗口只读入口（2026-12-12）**：`open_readonly_group_list` 校验数据根、主库、WAL、SHM 和 `bots.json` 路径。无库时只返回 Bot 摘要，不建库；缺配置按空列表处理，不吞掉解析错误。已有库以 `SQLITE_OPEN_READ_ONLY`、`query_only=ON` 和单个延迟事务查询：`status='active' ORDER BY updated_at_ms DESC,id DESC LIMIT 200` 使用 `idx_groups_status_updated`，非空时按 `group_id IN (...)` 一次查成员，使用成员表主键，内存按 `display_order,bot_id` 排序。与原快照共用 v1 库，无新增表、索引或外键。实测只读离线打开主库 SHA-256 不变；SQLite 可能创建空 WAL 和 SHM 辅助文件，不承诺目录字节不变。草稿只在窗口内存按群暂存，不写入业务库。

实测验证（2026-12-11，隔离目录 `/private/tmp/swarmbot-v05-entry/rt/cases/verified-4` 与 `cargo test --test v05_contracts`）：
- 真实文件 `swarm.db` 全部实测 `sqlite=3.49.1 journal=wal synchronous=2 fk=0`；
- Q1a/b/c、Q2、Q3、Q4a/b、Q5 及运行时 `reconcile_on_startup`、`read_snapshot_on_conn` 活跃轮查询（均命中 `idx_turns_active_status`）、`claim_dispatch`/`request_stop_turn`/`commit_run_cancelled_with_drain`（按 `turn_id` 左前缀命中 `idx_turn_runs_turn_root`）均经真实 SQLite `EXPLAIN QUERY PLAN` 验证无全表扫描，`watched_messages` 与对账运行加载均已批量化（零 N+1）；
- 重启对账以每轮单次 `BEGIN IMMEDIATE` 原子提交派发状态、出清收据、轮次终态、审计与 `revision`，在放行 `queued` 自动首发前及 `check_permit_fence` 开门前重载校验 `bots.json` 实时策略与群 `active` 状态；活态非停止失败（含实时撤权拒放或部分派发未知后兄弟收敛）均立即收敛至 `waiting_user / OUTCOME_UNKNOWN` 而不再滞留 `running`。

**仍未实测项**：默认应用数据目录未初始化；CASE-33 10 万消息/5000 轮真实规模压测、在线备份/回退演练及宿主机电源级断电耐久均待后续核准后实测。

### 7.1 复用表与拟新增字段

| 位置 | 中文业务语义与约束 |
|---|---|
| `swarm_group_turns.stop_id` | 首次持久受理停止的 UUID；NULL=未持久受理，非空全库唯一。与 `cancel_epoch`、状态、审计同事务，只增一次；不能清空。群、所有者、幂等索引和冻结快照沿 §2。 |
| `swarm_turn_dispatches.phase, plan_item_id` | phase 非空枚举 `planner/member/summary`，此处「派发」为本轮的一个稳定意图，不限首批根；单轮至多一个 planner、一个 summary。成员由公开计划产生时 plan_item_id 有值、轮内唯一，直点为 NULL。沿用 plan_order、observed_epoch 与 dispatch_state；收到合法启动记录才 accepted；已确认结束为 settled、从未开门且已撤销为 cancelled、身份/事实不明为 unknown。 |
| `swarm_turn_runs.parent_run_id, admitted_epoch` | parent 是逻辑拓扑父运行，直点可 NULL；计划成员/汇总关联已完成的规划运行，不要求共用该物理进程组。admitted_epoch 非负，冻结尝试获准代次。run_id 为服务分配 UUID；本切片每 dispatch 至多一次首次开门，未来换代不覆盖旧记录。 |
| `swarm_turn_runs.process_identity_json, through_source_seq` | 前者含 boot ID、PID/PGID、启动戳、所有者和许可阶段，仅执行边界使用；NULL 不自动证明没开门。后者 INTEGER ≥0，0 表示未接收持久事件，可信适配器推进最大已连续应用的序号。 |
| `swarm_turn_runs.terminal_receipt_json, drain_receipt_json` | 两类版本化收据，空值表示未证实；按 API §7.2 核身份、代次与终态。单次成功或失败不能被迟到另一个终态覆盖；清理证明匹配原尝试与当前停止操作。不是日志、PID 探活或心跳。 |
| `swarm_group_messages, swarm_audit_logs` | 旧表保存唯一进展卡、计划及结果；旧 seq 可更新而 revision 必推进。取消诊断以受限的 run/turn 关联审计项保存脱敏摘要，不进群流、不得存凭据。退出凭证与去重键不因原引擎的运行详情保留窗口被删。 |

目标 DDL 的增量表达（应合入未来首次正式 Rust 建库，不是历史产品的迁移）：

```sql
ALTER TABLE swarm_group_turns ADD COLUMN stop_id TEXT;
CREATE UNIQUE INDEX idx_turns_stop_id ON swarm_group_turns(stop_id) WHERE stop_id IS NOT NULL;
ALTER TABLE swarm_turn_dispatches ADD COLUMN phase TEXT NOT NULL DEFAULT 'member'
  CHECK (phase IN ('planner','member','summary'));
ALTER TABLE swarm_turn_dispatches ADD COLUMN plan_item_id TEXT CHECK (plan_item_id IS NULL OR phase='member');
CREATE UNIQUE INDEX idx_dispatches_single_lead_phase ON swarm_turn_dispatches(turn_id,phase)
  WHERE phase IN ('planner','summary');
CREATE UNIQUE INDEX idx_dispatches_plan_item ON swarm_turn_dispatches(turn_id,plan_item_id)
  WHERE plan_item_id IS NOT NULL;
ALTER TABLE swarm_turn_runs ADD COLUMN parent_run_id TEXT;
ALTER TABLE swarm_turn_runs ADD COLUMN admitted_epoch INTEGER NOT NULL DEFAULT 0 CHECK (admitted_epoch >= 0);
ALTER TABLE swarm_turn_runs ADD COLUMN process_identity_json TEXT;
ALTER TABLE swarm_turn_runs ADD COLUMN through_source_seq INTEGER NOT NULL DEFAULT 0 CHECK (through_source_seq >= 0);
ALTER TABLE swarm_turn_runs ADD COLUMN terminal_receipt_json TEXT;
ALTER TABLE swarm_turn_runs ADD COLUMN drain_receipt_json TEXT;
```

群→轮次→派发→运行和逻辑父级在写事务联查，非法关联拒写；未收口（含未知）时不允许删除群；不写工作区。保存确实需要保留的脱敏全文时，由应用在独立目录按运行身份命名，原子登记文件校验后再提交不透明输出引用；不读用户指定任意磁盘地址，未引用且无未知任务的临时文件才可回收。

### 7.2 事务与读写边界

1. **受理/计划**：按 DB-01 的身份和幂等键查重、写冻结快照。计划校验不占写锁；提交前按当前轮次及代次再验，唯一计划消息、结构化计划和每项派发意图与 revision 同事务。Stop 先赢则不写可执行意图。
2. **启动/停止**：先用短事务认领 intent，再登记受控启动进程身份；打开授权门需要与 Stop 代次在同一逐轮控制顺序重验。Stop 短事务设置首次 stopId/代次、撤销确定未开的意图、写 `stopping`/审计/revision。外部 spawn、管道、IO 或等待退出不在 SQLite 写事务内。失败时内存先冻结新启动，已有可信归属才可尽力停止；无法落盘不报成功。每轮出清后才设 `stopped`，重复请求/迟到帧不重置状态。
3. **事件/终态**：按 `(run_id,admitted_epoch,source_seq)` 校验归属及连续性，through 拒绝重复和旧帧。最终收据与出清凭证、派发/轮次终态、最终摘要/版本及审计同事务。清理旧运行的事实按当前 stopId 及旧尝试专门校验；不批准任何旧代次的新启动或用户投影。
4. **索引与负载**：Q1a/b/c 的群键集、Q2 复合去重、Q3 活跃部分索引与 Q5 PK 保持。选中轮的派发按 `UNIQUE(turn_id,plan_order)` 左前缀，运行按 `idx_turn_runs_turn_root` 左前缀批量查询，旧卡片按组+seq 联查，进展以 `idx_progress_per_run` 原地 upsert；不做 OFFSET、无界行、逐 run N+1。群快照同读事务带 revision，最近 50/至多 100、watch 至多 100、近轮 20；detail 有界按需。高频输出对单写者构成压力，进度合批约 250ms，停止/终态独立优先。按 CASE-33 的 10 万消息/5000 轮条件下检查 EXPLAIN、WAL 和锁/队列耗时，样本待核准，空库验收不冒充负载实测。

### 7.3 重启与恢复

| 落盘/运行事实 | 恢复动作 | 禁止 |
|---|---|---|
| 已提交闭合终态 | 原样读回，不启动新进程 | 不以缺卡片/断开通知覆盖回执 |
| 同实例可查且已绑定运行归属 | 连接原执行并补齐事务结果/版本；停止中按同 stopId 查出清 | 不开新 ACP Session |
| queued，权威记录证明未跨越启动门 | 重验权限与代次，只有仍获准才允许一次首次派发 | 不以 pending/无 PID 当作未执行 |
| starting/accepted，收据或身份缺失/冲突 | 设置根 unknown；一般 `waiting_user / OUTCOME_UNKNOWN`，已请求停止的保留 `stopping / OUTCOME_UNKNOWN` | 禁止自动重派、杀不明 PID、当作已失败/已停 |
| 库故障或版本高于支持 | 查到的历史可读、关受影响写入，恢复先对账；schema 变更按 §5 | 不静默建空库、不以回滚二进制代替数据恢复 |

本节最小建库、事务围栏与跨崩溃恢复已在隔离真实 SQLite `3.49.1` 文件库实测通过（`verified-4` 与 `v05_contracts` 7/7）；真实规模负载（CASE-33）、在线备份与产品环境迁移仍待后续验收。
