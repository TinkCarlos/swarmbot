# SwarmBot 项目重大注意事项与架构约束

## 版本迭代记录

| 文档版本/任务标识 | 北京时间 | 新增/修改/废止摘要 | 影响的章节 | 原因及需求/决定来源 | 适用代码版本/快照与环境 | 验证证据或未验缺口 |
|---|---|---|---|---|---|---|
| v0.1-design | 2026-12-11 11:17 +08:00 | 首次建立项目权威注意事项基线：汇总四份长期文档路径、4 进程运行时拓扑、核心工程陷阱实证、数据目录与优雅退场契约 | 全文（1～5 节） | 需求 [20261211-1029-swarmbot-详细需求文档.md](../.talking-us/20261211-1029-swarmbot-详细需求文档.md) (`v1.0`) 与设计 [20261211-1117-swarmbot-开发设计文档.md](../.talking-us/20261211-1117-swarmbot-开发设计文档.md) (`v1.0-draft`) | `ZeroGrok` v0.1.6；`AionUi` `e108b6b5`；`AionCore` `503a8719`；macOS APFS | Electron 37.7.0 加载 `ZeroGrok` 运行时探针已实跑通过；`AionUi` 本地编译构建待实施切片前实测 |
| v0.2-design | 2026-12-11 11:30 +08:00 | 按独立设计评审补正 `webuiBridge.ts` 精确行号、新增 `bridge-runtime.json` 对外部 CLI 的脱敏屏蔽与 `better-sqlite3`（`^12.4.1`）驱动约定 | §3, §4 | 独立设计评审意见 #2, #3, #6 及设计 `v1.0` | 同上 | 同上 |
| v0.3-design | 2026-12-11 11:48 +08:00 | 修订进程拓扑、权限和 CoW 边界、固定源码与产物的区别、分切片探针及运行/回退责任 | §1–§5 | [设计 v1.1](../.talking-us/20261211-1148-swarmbot-开发设计文档.md)，审核 P1-01～10 与 P-01 | AionUi `e108b6b5`、AionCore `503a8719`、ZeroGrok `3dd6d4a6`，macOS arm64/APFS 目标 | 上游静态核对及 SQLite 空库探针；目标版本开发构建、权限与真实远程入口未验 |
| v0.4-design | 2026-12-11 12:26 +08:00 | 记录 V-01 固定提交/锁、arm64 构建及原生 ABI 修正，区分打包后端与源码基线 | §1、§4–§4.1 | 设计 v1.1、用户授权隔离探针 | macOS 27.0.1 arm64/APFS、Node 22.23.3、Bun 1.4.5 | 编译/打包/包内 SQLite/AionCore 独立冷启动通过；完整 Electron 冷启动在保护环境中受阻 |
| v0.5-design | 2026-12-11 14:31 +08:00 | 补 Iced 首个只读执行边界与 R-01/R-02 证据 | §6；D-06、R-01/R-02 | [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md) | 本机 M5/macOS 27.0.1；ZeroGrok 3dd6d4a6 | R-01 薄片、R-02 TS 离线实测；新 Rust 路径待验 |
| v0.6-v05-impl | 2026-12-11 16:08 +08:00 | 登记 SwarmBot 最小 Rust UDS 执行进程实装基线、macOS XNU 僵尸进程组 `EPERM` 实证陷阱及 V-05 分层重判结论 | §1、§6 | 用户授权最小 Rust 实现并重判 V-05 | 本地未提交 `swarmbot v0.1.0`（Rust 1.97.1、SQLite 3.49.1、macOS 27.0.1 arm64） | 隔离沙箱 `verified-4` 实跑 V-05 六场景 + 并发竞态 + 僵尸组（含重挂 PID 1 后代）停止全部通过；Iced UI、真实 ACP 与真实 CLI 仍关闭未放行 |
| v0.7-iced-ui-slice | 2026-12-12 18:18 +08:00 | Iced 与无头守护进程分离构建、按需启动 | §1、§6 | 用户要求最小 Iced 群聊接入离线 UDS | 本机未提交，macOS 27.0.1 arm64、Rust 1.97.1、Iced 0.14.0 | 临时签名包真窗建群、IME、按轮停止和重开通过，产品未放行 |
| v0.7.1-group-submit-watch | 2026-12-12 18:33 +08:00 | 更新桌面客户端及临时签名前的构建哈希 | §1、§6 | 继续修复跨群发送与长会话进度追踪 | 本机未提交，macOS arm64、Iced 0.14.0 | 临时签名包双群独立发送，UDS、只读 SQLite 和重启快照一致 |
| v0.8.0-desktop-offline | 2026-12-12 20:04 +08:00 | 记录现行离线交付及受限项 | 7. 节 | 完整需求 1238、Iced 1431 | Apple Silicon / APFS | 见 desktop-product 验收清单 |
| live-execution | 2026-12-12 22:46 +08:00 | 本机受控订阅模式 | 8. 节 | 用户本轮授权、1238 / 1431 | 0.8.0 本地增量，macOS / APFS | 见 live-execution 验收记录 |
| live-40 | 2026-12-13 08:41 +08:00 | 订阅准入、运行标签、隔离启动与验收边界 | §8 | 本轮授权、AC-04～10 | 0.8.0 / Apple Silicon / APFS | reg40、iso40、labelReview40；见 live-execution 记录 |
| v1.2-design.1 | 2026-12-13 10:53 +08:00 | 原生资源、技能隔离与回退红线（待实施） | §9 | [需求 v1.2 · 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[本版设计](../.talking-us/20261213-1053-swarmbot-开发设计文档.md) | 0.8.0 / live-40 · macOS arm64 | 静态核对，未实施 |
| v1.2-design.2 | 2026-12-13 11:18 +08:00 | 明确可开发范围、隔离门槛与兼容红线 | §9 | [需求 10:46](../.talking-us/20261213-0918-swarmbot-详细需求文档.md)、[独立评审修订](../.talking-us/20261213-1118-swarmbot-开发设计文档.md) | live-40 / macOS 27.0.1 arm64 | 只读样本、协议与空库验证；未迁移或发布 |
| v1.3-design.1 | 2026-12-13 14:10 +08:00 | 原版宿主、单 Rust 写者、回退和身份隔离 | §10 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md) D-13～15 · [完整开发设计](../.talking-us/20261213-1410-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / SwarmBot 0.8.0 + live-40 源码，macOS arm64 | 只读比对和设计；独立应用、共存与渠道未验 |
| v1.3-design.2 | 2026-12-13 14:42 +08:00 | 明确原启动与打包副作用、单域入口和 Rust 持久化顺序 | §10 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[独立复审修订](../.talking-us/20261213-1442-swarmbot-开发设计文档.md) | AionUi 6744099b / ZeroGrok 3dd6d4a6 / S 05ba3ff6，macOS | 核 2344 个上游 blob，未运行宿主 |
| v1.3-design.3 | 2026-12-13 14:58 +08:00 | 双引导隔离、双单聊和独立资源打包 | §10 | [需求 v1.3](../.talking-us/20261213-1354-swarmbot-详细需求文档.md)、[复核 §13.1](../.talking-us/20261213-1458-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 独立回执逐项对源，未实施 |
| v1.4-design.1 | 2026-12-13 16:24 +08:00 | 用户自选技能，不影响运行授权及发布 | D-16 · REQ-10/11 | [需求 v1.4](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | A 6744099b / Z 3dd6d4a6 / S 05ba3ff6 | 用户确认，文档修订，产品未实施 |
| v1.5-design.1 | 2026-12-14 09:31 +08:00 | 随 D-17 移除签名前准备 `ego-browser` Skill 要求，保持零触碰个人浏览器与软链 | D-17 · REQ-10/11 | [需求 v1.5](../.talking-us/20261213-1624-swarmbot-详细需求文档.md)、[设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) | 同上 | 用户确认，进入第 1 期实施 |
| Fusion-Unified | 2026-12-13 20:40 +08:00 | 统一入口 | §11 | 用户纠正原生功能归属 | macOS arm64 · 6744099b 增量 | 37 项测试、解压真窗；非全量验收 |
| mira-sessions-bots-20261229 | 2026-12-29 14:11 +08:00 | 明确命令、代理、索引和账号边界 | §12 | 会话、Bot 与终端补图确认 | macOS arm64 · [源码快照](../.closed-loop/tasks/mira-sessions-bots-20261229/source-ready.sha256) | [逐项实测](../.closed-loop/tasks/mira-sessions-bots-20261229/test-report.md) · DSH 凭据缺失，未验证模型回答 |
| mira-trace-20261229 | 2026-12-29 15:20 +08:00 | 本地工具与执行展示边界 | §13 | 三张会话截图与确认稿 | 本地 macOS arm64 | [定向验收](../.closed-loop/tasks/mira-trace-20261229/test-report.md) |
| dsh-native-20261229 | 2026-12-29 16:02 +08:00 | DSH 本机凭据 | §14 | 继续修复确认 | 本机 macOS arm64 | [实测](../.closed-loop/tasks/dsh-native-20261229/test-report.md) |
| group-chat-v3-phase3 | 2026-12-30 12:41 +08:00 | 群聊路由与整轮合回边界 | §15 | 已确认的群聊 v3 Phase 3 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase3/test-cases-report.md) |
| group-chat-v3-phase4 | 2026-12-30 13:39 +08:00 | 桌面群聊联调边界 | §16 | 已确认的群聊 v3 Phase 4 | macOS arm64，本地源码 | [定向验证](../.closed-loop/tasks/group-chat-v3-phase4/test-cases-report.md) |
| group-chat-v4-phase1 | 2026-12-30 14:54 +08:00 | 原生恢复适用范围与回退 | §17 | 已确认的 v4 Phase 1 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase1/test-cases-report.md) |
| group-chat-v4-phase2 | 2026-12-30 15:40 +08:00 | 按需组装的预算、换新与授权边界 | §18 | 已确认的 v4 Phase 2 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase2/test-cases-report.md) |
| group-chat-v4-phase3 | 2026-12-30 16:22 +08:00 | 按依赖执行与整轮发布 | §19 | 已确认的 v4 Phase 3 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase3/test-cases-report.md) |
| group-chat-v4-phase4 | 2026-12-30 17:12 +08:00 | 轻量执行的授权和降级边界 | §20 | 已确认的 v4 Phase 4 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase4/test-cases-report.md) |
| group-chat-v4-phase5 | 2026-12-30 18:18 +08:00 | 宿主验证的执行边界 | §21 | v4 Phase 5 和 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v4-phase5/test-cases-report.md) |
| group-chat-v5-phase1 | 2026-12-30 19:45 +08:00 | 观测信任边界与开销归因口径 | §22 | 已确认的 v5 Phase 1 与 TodoNotch 实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase1/test-cases-report.md) |
| group-chat-v5-phase2 | 2026-12-31 10:25 +08:00 | 前置验收防伪边界与隔离测试分权 | §23 | 已确认的 v5 Phase 2 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase2/test-cases-report.md) |
| group-chat-v5-phase3 | 2026-12-31 11:00 +08:00 | 轻量开放编码的锚点信任边界与升级控制 | §24 | 已确认的 v5 Phase 3 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase3/test-cases-report.md) |
| group-chat-v5-phase4 | 2026-12-31 12:10 +08:00 | 共享证据缓存权限先验、单事实直答时序与轻量审查边界 | §25 | 已确认的 v5 Phase 4 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase4/test-cases-report.md) |
| group-chat-v5-phase5 | 2026-12-31 14:40 +08:00 | 动态预算调度的召回兜底、升级止损与暂存层 fail-closed 边界 | §26 | 已确认的 v5 Phase 5 与 TodoNotch 非 Codex 真模型实测 | macOS arm64，本地源码 | [定向验收](../.closed-loop/tasks/group-chat-v5-phase5/test-cases-report.md) |

## 26 动态预算调度的召回兜底、升级止损与暂存层 fail-closed 边界 · 2026-12-31

通用证据窗口以「零漏召回与安全优先」为前提：附件聚焦窗口仅在非全局总结且高置信命中时启用，弱命中 `≤8 KiB` 与全局总结 `≤8 KiB` 自动回落全文保留，`>8 KiB` 零命中 `0-Token` 回退原生 CLI；超长单行强制按命中词 UTF-8 边界居中裁剪至 `≤cap`；任何未完整覆盖原文的片段均置 `clipped=true` 且严禁写入 `acked_evidence`。`ExactSha` 仅在唯一锚点（`count==1` 且整行唯一）落入 `~1,100 B` 窗口时缩小片段，否则自动回落 `4,096 B`（`executionV5=false` 保持原逻辑）。审查代码窗口按「导入头 → Diff hunk → 整词加权符号窗口 → 声明骨架」分层填充，避免前部低分 stem 挤掉尾部核心声明。

预算与暂存层防线坚持 fail-closed：前置轮次止损通过 `check_turn_usage(..., Some(u64::MAX))` 对 `partial`/缺失用量已结束行报错阻断（仅 `used == 0` 且无异常行放行首呼以保留回执门禁）；`needRead` 与 `repair` 二次调用前必须实时重查最新已落账用量防并发兄弟绕过上限，严禁盲升完整 CLI；暂存层 `overlay.read_paths` 与 `select_light_review` `net_changed_paths()` 已全部收紧为 fail-closed，报错绝不静默回落基础目录 `self.cwd` 或历史 `changedPaths`。继续停用无额度 `openai-codex`，Claude 暂缓，所有对照严格限定在 Pi `deepseek/deepseek-flash`（`low`）同模型内；跨阶段保留 `[P4-5]` 与 `[P5-6]`（A20/B20/C10/D5 正式样本与百倍吞吐/缺陷率压测）不变。

## 25 共享证据缓存权限先验、单事实直答时序与轻量审查边界 · 2026-12-31

共享只读缓存严格遵循「先鉴权、后查缓存」原则：权限版本（实时 DB `binding_epoch` + 角色范围 + 禁改模式）、群组可见范围与快照版本共同组成隔离键；`chat` 模式 Bot 绝不越权读取工作区文件或命中 `workspace_ro` 缓存，附件 `read_attachment_cached` 内部统一查取实时 `group_binding` 以杜绝跨入口键漂移。`host_attachment_reply` 必须在 `GroupTurn::begin` 将附件转为 `state='live'` 后的 `Turn::route` 阶段执行，严禁放入 `Turn::claim`。

轻量独立审查仅替代「模型如何低成本获取只读证据」，不削弱审查独立性：严禁执行者自审或以验证收据冒充独审结论；补读 `needRead` 封顶 1 次、不升级完整 CLI，二次仍不足明确置 `ok=false`/`partial=true` 失败留账；暂存层 `overlay.read_paths` 静默 `.ok()` 回落已在 Phase 5 收紧为显式 fail-closed（见 §26）。本期继续停用无额度 `openai-codex`，Claude 暂缓，所有对照严格限定在 Pi `deepseek/deepseek-flash`（`low`）同模型内；跨阶段保留 `[P4-5]` 与 `[P5-6]` 不变。

## 24 轻量开放编码的锚点信任边界与升级控制 · 2026-12-31

未知目标文件 SHA-256 的开放式轻量编辑仍遵循不可信模型边界：宿主掌握文件路径、基线 SHA-256、锚点偏移、权限策略与独立验收条件，模型仅通过无工具、无 MCP、无会话的 `completePiLight` 返回结构化操作与新代码文本。所有结构偏移基于与原文 1:1 等长的字节掩码（`mask_comments_and_strings`），禁止从混杂散文中抽取多个 JSON 块，并在 `insert_before` 时保留紧邻前置文档注释以避免劈开声明说明。

为防止轻量失败后升级完整 CLI 造成双重扣费，准入前必须确认独立验收充分性（目标文件 `symbol_rules` 或非 `interface-check` 的编译器/测试门禁）、单文件 `≤64 KiB` 与锚点容器存在；缺失任一前提时直接 0 Token 回退原生 CLI。进入轻量路径后，可修缺陷至多允许 1 次脱敏最小错误反馈修复且两次用量 100% 入账；非可修错误（0 用例匹配、跳过断言、`P1` 基线篡改、凭据、超时/取消、未知终态）零重试止损，二次失败即 `GATE_FAILED` 零写回，禁止盲目升级完整 CLI。本期停用无额度的 Codex，Claude 继续暂缓，全部对照严格限定在 Pi `deepseek/deepseek-flash`（`low`）同模型内；跨阶段保留项 `P4-5`（GPT 轻量问候 4.896s > 2s）与 `P5-6`（正式规模样本与压测）不变。

## 23 前置验收防伪边界与隔离测试分权 · 2026-12-31

模型自述（`P4`，含文字声称已修改或已自测通过）永不作为交付完成或发布依据：当未知目标文件 SHA-256 时，宿主必须在启动成员前冻结 `P0`–`P3` 验收条件，并在合回及制补丁前同时覆盖 `dispatchV4` 暂存层、`v3` 暂存层、单人 `DirectTurn`、`ReplaceRun` 换代重试与无暂存 `peer_call` 子运行。在默认大小写不敏感的 macOS APFS 卷上，冻结受保护测试基线须按磁盘真实顶层目录与 `(dev, ino)` 去重，防止 `Tests/` 与 `tests/` 双重录入误拦合法授权修改；声明校验须按目标语言规则剥离注释、单双引号、模板串、多行原始串与字符字面量（保留 Rust 生命周期），防止注释或死字符串冒充目标方法。

扩展行为验证器运行真实项目测试代码，必须遵守三道硬隔离：（1）仅限闭合目录与严格参数白名单，严禁把模型输出当作 Shell 命令，且不得向模型放开工程构建/测试/联网权限（执行与验证严格分权）；（2）在 `0700` 私有 APFS 克隆内剥离 `.git`/`.swarm*` 元数据、逐级校验非软链父目录后注入临时 `P3` 边界测试，以 `env_clear()` 与 `process_group(0)` 限时运行并在退出或取消时 `SIGKILL` 出清整个进程组，任何编译错误或测试失败诊断仅保留规范相对路径、行列号与安全标识符，绝不回显源码字面量或环境变量；（3）对 `swift test`、`cargo test` 与 `vitest` 必须核验实际通过用例数 `> 0` 且无新增跳过/`todo`，阻断退出码为 `0` 的空过滤假绿。同模型对照须在同一可用模型与相同推理档位内对齐基线（本期统一为 Pi `deepseek/deepseek-flash` `low`），禁止跨模型直接折算历史 Codex 优化倍数；跨阶段遗留项 `P4-5`、`P5-6` 与 Claude 暂缓状态继续保留。

## 22 观测信任边界与开销归因口径 · 2026-12-30

Worker 仍是不可信子进程边界：宿主仅投影固定枚举、单调时间上限、最多 32 条响应与 32 次工具调用、非负字节计数及 32 位小写十六进制 HMAC 摘要，重新计算 `repeatedRequest` 与 `repeatedResult`，任何越界字段或原始路径一律丢弃或拒绝，且绝不改动 `activity::summary` 的权威计费口径。HMAC 密钥由守护进程启动种子与轮次 ID 派生并在 Worker 读取后立即从环境变量删除，仅供同轮内相关性诊断，不得用作权限凭据、跨轮缓存键或跳过工具执行的依据。

Phase 1 只落地计量与归因，不拦截 CLI 工具或改变执行路径。对开放式编码开销必须区分：（1）同一提示词经轻量 SDK、无工具 Pi CLI 与带工具工作台测得的首次固定前缀增量；（2）多轮工具往返（`read` → `edit` → 汇报）对系统/工具前缀及已读文件正文的重复计费（即使命中上游 `cacheRead` 仍计入总输入 Token）；（3）真实同参重复工具请求（TodoNotch 六次开放编码实测均为 0 次，不得虚报去重收益）。一期数据仅解释瓶颈去向，不代表正式十倍 Token 目标达成；GPT 轻量问候超时（P4-5）、多项目正式规模样本（P5-6）与 Claude 暂缓状态保持不变。

## 21 宿主验证的执行边界 · 2026-12-30

目前开放的命令是固定 Xcode 工具链的 Swift 解析。只向私有临时目录写入获准的 Swift 文本，保留 main.swift 的入口语义，固定编译器参数、清空环境，不运行应用、构建脚本、安装器、Shell 或模型提供的代码。命令限时 10 秒，限制诊断采集，群聊只显示错误类别与文件位置。依赖标准位置的 Xcode 工具链，不可用时拒绝执行。解析成功不能替代类型检查、单元测试或用户验收。

在整轮准备发布时做验证。命中收据也要核实当前字节和授权，并把已验证版本变为最终合并须匹配的精确摘要。任务结果复用和验证复用分别计数。未指定最终精确摘要时，同一文件的后继编辑必须保留前驱已产生的行级改动。超过 Myers 界限或无法确认改动仍保留时拒绝发布。确需改写同一区段时应指定最终文件摘要。关闭执行分级可停止使用新入口，旧群引擎、离线内核不能自动把未知门禁判为通过。仅在临时实例和 TodoNotch 的独立副本做过验证，未改安装版本。GPT 轻量问候耗时仍超过目标，Claude 继续暂缓。

## 20 轻量执行的授权和降级边界 · 2026-12-30

分级仅在工作台群聊启用。Pi 轻量路径复用本机正式安装的模型运行库，要求可识别的标准安装路径、权限和明确模型。每次调用均无工具、无 MCP、无项目插件或原生会话。轻量调用服务的是该成员明确授权的模型，不能借此改账号或替换指定模型。运行库不受支持时可关闭轻量授权并选择原生模式。已发送但结果未知的请求不得自动重新扣费。预设回复仅适合用户主动配置，不参与真实模型达标判断。

受控修改只向模型提供该任务目标、文件名、原文版本和最多 4,096 字节的必要片段。模型只能给出一处唯一的原文替换及原因。宿主拒绝命令、未知字段、歧义、失效版本和不匹配的结果摘要，不执行模型返回的代码。通过检查后仅在隔离沙箱应用，沿用授权检查、成本预算、宿主 Diff、依赖隔离及整轮发布。已收取的失败用量同样留在账本。预算门禁无法撤回供应商已经产生的消耗。

轻量开销及延迟取决于本机运行库和具体供应商。比较应当固定模型、角色和输入，分开统计本地预设、真实轻量与原生执行。不同模型之间不直接计算优化倍数。

## 19 按依赖执行与整轮发布 · 2026-12-30

按需启用方式见 [API §20](api.md)。未明确分工的小范围强耦合任务优先单人负责。普通话语中的自动分工依赖确定性规则，复杂分叉请明确声明任务和路径。独立审查和多模型比较需要真实执行。自动复用只针对可证明等价的已合入工作，要求当前有覆盖全部目标文件的 FileSha256、同群同配置同请求以及一致的授权和相关输入，不用成员自述或仅有文件存在作证明。

就绪任务按依赖、资源余量、会话条件和近期耗时、Token 记录排序。无关任务无需等待整批结束。独立任务从轮初基线启动，后继基于 APFS 克隆和经核实的文件版本构造专属视图。每个版本按内容摘要保存。只允许任务范围内的实际变更进入暂存目录，唯有必要交付通过验证后才经 SerialMergeQueue 合回。两次无效进展触发熔断。

Peer 沿用父级白名单、群成员和权限限制。新调度下写任务须在计划中认领，不能通过 Peer 另开未分配的写手。异步子任务收口后再结算。不能确认结果、原依赖版本失效或依赖暂存已清理时不重放旧执行。已出清的独立写任务恢复使用仅补丁模式。保留真实工作目录授权检查和只读通道隔离。

## 18 按需组装的预算、换新与授权边界 · 2026-12-30

单次宿主新增内容以约 4,500 Token 为软目标。当前原文、历史约束、职责范围、证据、交接、验证错误、索引分别以 500、500、250、2,000、500、500、250 估算。关键内容和明确指定的历史允许超出并标记。保留完整账本，普通提问中的撤权不得按标点丢弃。非指定历史可省略明确分隔的代码示例，点名轮次可恢复原文。没有额外摘要模型调用。

符合 Phase 1 恢复要求的原生线程，在已确认 25 轮、最近一次输入较首次增长至少 4,500 Token 或达到可解析窗口的 75% 时，于下次调用前换新。临时 CoW 工作区继续冷启动。仅对可检索、未进入分阶段暂存且有明确冻结范围的请求提供代码定位线索。使用目录描述符读取至多 16 MiB 的既有 CodeGraph 索引副本，逐文件核对版本及符号所在行。索引缺失、过期、存在未合并 WAL 或查询失败时回落同一授权范围内的冻结文本。仅输出路径、行号、符号和版本短摘要，不自动建索引或附加项目源码。

## 17 原生恢复适用范围与回退 · 2026-12-30

适用场景为具备稳定身份凭据和目录的工作台群聊成员、单 Bot 的 chat / plan 模式。启用方式见 [API §18](api.md)。认证文件不可确认、链接工作树、额外命令参数、ACP、无持久化能力的引擎、可写或临时 CoW 目录均按冷启动处理。只复用同会话同成员的原生线程，不复用进程、旧 MCP 令牌或授权。显式比较、问候、替换、Peer 和独立直接任务不得复用主线。持续保留 APFS clonefile 与轮末合并约束。

会话指纹区分模型配置、推理、工作台会话、目录和项目、权限与成员版本、群绑定、当前工具、工作区策略、相关配置与凭据文件元数据。只比对所属 Git 的 HEAD 元数据，不执行 Git 或打开外置 gitdir。不能确定时按新线程处理。API-19/21 只读审阅入口不变。详情见 [数据库 §17](database.md)。

`maxTotalTokens` 是回执后的执行门禁，不能约束供应商已产生的消费。v4 终态未知、硬预算不可核实或超额时不得自动备援。重启后先读回终态并核对。更换 CLI 版本需要重新核对用量语义，不能把缓存量直接当实际账单。

## 16 桌面群聊联调边界 · 2026-12-30

桌面端和宿主需要一起更新，接口见 [API §17](api.md)。首次清单只用于首屏，完整资料和群历史属于后续读取。附件界面上的 2 KiB 是预览预算，资产仓保存脱敏正文。仅缺少审阅通道的旧渲染环境使用带明确截断提示的旧预览。单派补充和问候待命通过现有群聊输入框送出，保留原有工作区权限。受限 WebUI 仍禁止附件及多模型对比。

隔离联调用 `SWARM_PHASE4_DESKTOP=1` 显式启用。测试启动隐藏的 Electron 工作台窗口、真实预加载、主进程和独立 Rust 守护进程，复用既有群聊与 CoW 契约工作器。测试剥离 AionCore 配置服务，语言、主题和字体偏好可能出现离线提示。此结果不涵盖真实模型计费、打包安装和生产验收。

## 15 群聊路由与整轮合回边界 · 2026-12-30

工作台群聊先用确定性规则处理点名、问候和小范围写任务。需要分类时可通过 `SWARM_PROVIDER_PORT` 访问本机直连配置，路由预算 1500 ms。服务不可用、超时或返回非法成员时，改用本地职责和权限评分。成员没有区分度时保留 `[PASS]` 自筛。关闭开关的方法见 [接口文档 §16](api.md)。

有自动写入的多阶段任务和多写手轮次使用 `data_dir/staging/turn-<id>/{base,overlay}`。克隆使用 APFS clonefile，不允许复制兜底。后续阶段从暂存层继承，轮末通过 SerialMergeQueue 合回净改动。冲突、停止、成员失败或门禁拒绝时不发布半成品。启动恢复仅清理本轮次命名空间内的孤儿暂存目录。审阅和对比的仅补丁模式继续有效。

## 14 DSH 原生凭据 · 2026-12-29

DSH 只从标准应用安装位置选择官方 CLI。启动已提供 DEEPSEEK_API_KEY 时沿用启动密钥，否则官方 DSH 的凭据服务可在受限进程内读取自己的本机配置。只读源目录与每次调用的临时目录分离。设置 SWARM_DSH_CREDENTIALS=launch 只允许启动凭据。模型目录探测不代表认证成功。 见[实测记录](../.closed-loop/tasks/dsh-native-20261229/test-report.md)。

## 13 本地工具与执行展示边界 · 2026-12-29

适配器按各 CLI 的真实事件提供可选统计，思考正文和工具参数不进入进度。DSH 0.4.0-rc.1 的 headless 默认关闭交互凭据服务，安装且有桌面配置不能证明可调用。见 [DSH 诊断](../.closed-loop/tasks/mira-trace-20261229/dsh.md)。本轮未调整鉴权。

## 12. 会话工具与协作边界（2026-12-29）

1. 桌面仅执行当前工具目录中可确认的命令。Pi 选择器通过随包的 `pi-dialog.mjs` 启动，默认不保存会话，不加载工作区扩展、工具或 MCP。仅可恢复的原生 Pi 历史允许 `/tree`，树视图与同一历史的原生终端互斥。接力草稿沿用原目录，不能借用原工具历史。没有专用处理器的操作明确提示限制。
2. Pi 的受限运行不加载本地扩展，检查型号要与对应权限下的真实目录一致。`.codegraph` 是工作区本地索引，沙箱比较跳过该目录。其他文件仍受类型、512 KiB 和单轮变更数量限制。
3. `WEBUI_PROXY_REQUIRED` 约束远程 WebUI。保留可信反向代理和访问控制，本机多 Bot 运行不依赖开启 WebUI。
4. DSH 使用本机 headless 配置和随包的 `dsh-chat.yml`。桌面登录、Pi 供应商和 DSH 凭据相互独立。直连 Bot 及 DSH 的只读、规划、询问模式保持无工具。DSH Bot 选「代理执行」后可在绑定工作区的 APFS 隔离副本中自主执行离线命令、编辑和验证，变更仅生成待审补丁。两者均不允许继续转派。见[适配器说明](../desktop/swarm-adapter/README.md)。
5. 保留 `swarm-build.mjs` 和 `swarm-afterPack.cjs` 的内置 MCP、适配器、原生二进制及零预装外部技能校验。预览包不替换个人安装。
6. 在 `desktop/` 执行 `bun run swarm:pack` 时，使用包内 Electron 从 `app.asar` 加载 `better-sqlite3`，在内存库查询 SQLite 版本。默认在 macOS arm64 上遇到 ABI 不匹配时，只在产物内重建一次再复查。预编译模块不可用时停止构建，保护开发依赖。`FORCE_NATIVE_REBUILD=true` 强制重建，`false` 跳过同架构重建。两者都必须通过校验。成功日志含 `SQLITE_OK`、Electron 版本、ABI 和架构。见[实测记录](../.closed-loop/tasks/swarm-sqlite-pack-20261229/test-report.md)。
7. 同一条 `bun run swarm:pack` 在 SQLite 和资源校验后，用临时目录在后台启动刚打出的 macOS 应用。自检等待主窗口首帧和工作台加载，通过真实 IPC 与 UDS v2 取回 `WorkbenchSnapshot` 并核对引导状态，再请求本次 AionCore 的 `/health`。应用和服务正常退出、临时目录回收后才输出 `STARTUP_OK`。超时、缺少回执或强制清理都会使打包失败。自检跳过可选的 MCP 迁移和本机 CLI 探测，不验证模型账号。见[启动验收记录](../.closed-loop/tasks/swarm-startup-pack-20261229/test-report.md)。

### 一键更新本机 SwarmBot Fusion

在项目根目录执行以下命令。如果当前在 `desktop/`，可直接执行 `bun run swarm:install`。

```sh
bun run --cwd desktop swarm:install
```

适用于 macOS arm64 图形会话，需有 Swift 工具链、项目构建依赖和 `/Applications` 写权限。更新会正常退出旧实例，请先保存输入框草稿和未保存的编辑内容。遇到活动任务、终端、无法判断空闲状态或并发更新时，命令会停止，不强制结束进程。

1. 复用 `swarm:pack`，在独立的 `desktop/dist-swarm-install-<UUID>` 目录生成和验证新版。
2. 在安装目录所在卷暂存并比对包内容，原子替换 `/Applications/SwarmBot Fusion.app`，保留回退副本。
3. 校验安装副本和真实桌面实例，检查窗口首帧、工作台快照、AionCore 健康接口及两个服务的进程路径。安装后验收失败时尝试恢复旧版。若无法安全退出或确认目录身份，保留回退目录并显示路径。
4. 只清理可识别且未变化的同产品旧构建和本次备份。看到 `UPDATE_OK` 表示完成。保留最新构建、用户数据和其他应用标识的程序。只需预览包时仍用 `bun run swarm:pack`。

**版本与构建时间**　打开「设置 → 关于」可查看当前运行的版本号和按本机时区显示的构建时间。一键更新以已安装的版本为准，自动递增补丁号，例如 `2.2.2 → 2.2.3`。首次安装或项目基准更高时使用 `desktop/package.json` 的版本。只打预览包时使用项目基准，不递增。更新不改写项目版本文件，回退到旧版后重试不会跳号。

构建开始时只取一次 UTC 时间。打包时核对 macOS 的 `Info.plist`、Electron 的 `app.asar/package.json` 与本轮构建信息，结果见 `VERSION_OK`。安装日志的 `UPDATE_OK` 也会显示版本和 UTC 构建时间。

## 11. 统一入口（本地试用）

用户再次确认 D-13～15：原生 AionUi 是唯一应用框架，不允许用单独的“返回 AionUi”或自建主屏分流。原生首页、设置、普通会话、团队、定时、搜索和历史为基线；只增加插件协作、项目历史、原生工具分栏、命令等。B 视觉与毛绒头像保留。安装包 target/macos/unified/SwarmBot-Unified-arm64.zip，开发机临时签名，未公证、未发布。

## 10. AionUi 产品边界与切换红线（v1.4-design.1 · 待实施）

### 10.1 唯一目标与证据强度

[开发设计 v1.4-design.1](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) §1～13 定范围，[接口 §11](api.md) 定入口与权限，[存储 §11](database.md) 定单写与恢复，[回归 §9](features-and-regressions.md) 定验收。下方 §8/7 是旧本机受控与离线行为，§9 为历史设计，只继承未冲突的安全和审阅要求。旧版 Iced 进程、窗口、打包方式、TS 常驻编排、双库对账、兼容宿主截图不再是目标。不得从旧段的阶段性 READY 推导本版放行。

- AionUi v2.2.2 固定 6744099b279b991c17e31c243f0920477bd31cb6，根 package.json 指 AionCore v0.2.2。本次重新取得完整源码归档，按未截断的 Git tree 逐 blob 重算对象 ID，2344/2344 一致；这是源身份核验，不是全功能审查或集成构建。新开工先锁完整源、依赖、AionCore 实际构建与许可；不混用 e108b6b5 或原 IDE。不得修改 AionCore 源码/库。保留 Apache-2.0 及适用 NOTICE、变更与署名，AionCore 根许可证和 workspace 元数据差异按实际文件核，ZeroGrok 随附相应许可（按 D-17 不再默认打包 `ego-browser` Skill）。
- 本工作树由父仓排除，父 HEAD 不代表 SwarmBot 版本。记录文件清单再实施。原插件、仓库、bot 数据、旧 AionUi、旧独立应用和个人浏览器/技能一律保护。禁止直接改原安装、原仓依赖或签名制品；同源引擎用锁定快照和独立差异清单。升级上游重生成源码和操作对照。
- 核心拓扑：原 Electron/React 与 C 做原操作。新增 Rust 私有 zerogrokd 是协作唯一调度和 DB 写者，合入 SwarmBot 调度、ZeroGrok 槽与 CoW 核心；各 CLI、薄事件扩展和 OS 辅助不是并行调度器。禁止常驻旧 Node MCP/旧 Iced daemon、共享插件 socket、从 CDP/IDE 日志恢复会话。D-16：ponytail 由用户自选。SwarmBot 不随包默认安装、不自动补装或调用；安装、开发、只读审查、重试和写回均不以它为条件。原生用户偏好不变。

### 10.2 首启易漏的隔离点

| 源位置（相对 AionUi packages/desktop/src） | 约束与失败结果 |
|---|---|
| index.ts:8,88–98,1073–1075；process/utils/configureChromium.ts:16–40,144–151,289 | 配置身份早于任何缓存路径或单例锁；独立协议与实际签名 ID，保留路径语义不抢系统默认应用；禁删原用户旧 CDP 注册文件。打包版不能依赖测试环境覆盖。 |
| common/platform/index.ts:11–46、common/config/appEnv.ts:19–23、process/utils/configureChromium.ts:16–40 | 惰性初始化和常规入口共享身份解析，开发、第二实例、测试和发行根互斥。后缀函数不决定基名，改 process/utils/utils.ts 的产品别名调用方。不得把已设置的测试根二次改回 AionUi-Dev。 |
| process/utils/utils.ts:94–113，initStorage.ts:61,372–443 | 改产品名不能防止操作 ~/.aionui 和 ~/.aionui-config。独立短路径、缓存、工件、凭据与目录；只在本产品根内识别旧资料，验证非链接和授权。既有个人资料绝不自动搬迁。 |
| 仓根 packages/web-host/src/backend-launcher.ts:219–236,1078–1084、packages/web-cli/src/index.ts:79–118,275；桌面 process/utils/webuiConfig.ts:90–114,242–244、common/platform/NodePlatformServices.ts:38–41 | 校验桌面和无窗口模式下实际 dataDir、日志、缓存、工作路径、agent registry 与退出回收根；禁向其它产品遗留进程发送停止。独立实例开关，原 Web 与协作 Web 不相互授权。 |
| process/services/{updateFeed,autoUpdaterService}.ts，process/bridge/updateBridge.ts | 原更新交互保留，产品更新只信自己的发行身份与渠道，缓存和签名匹配。不将原官方包或插件更新覆盖本产品。协作管理更新另走 API-31；缺渠道明确不可用，不能记作完成。 |
| process/utils/deepLink.ts:10–21,52、process/services/autoUpdaterService.ts:195–206 | 候选 bundle ID 为 com.swarmbot.fusion、协议 swarmbot-fusion；非发行环境不注册默认处理器。开发 dev-app-update.yml 的 updaterCacheDirName 与发行缓存分别校验，不允许原 com.aionui.app 或其它实例接管。 |
| 仓根 packages/desktop/electron-builder.yml:1–11,105–114,132–164,188–222；scripts/afterPack.js、afterSign.js:17–49 | 也要改打包声明，防止安装时抢协议；保留原 C、hub、public 与校验；Rust 可执行文件签名前加入、签后验嵌套身份与内容，不能在 asar 内拉起（D-17 不打入 `ego-browser` 或 `ego-lite`）。禁带真实公证/上传凭据作验证。 |
| 仓根 scripts/dev-bootstrap.mjs:91–125,160–161、packaged-launch.mjs:17–76 | 不能用按名称或端口清进程的辅助脚本验证共存；不能让原 prepare 在父仓安装 Git hooks。签名、PID、启动戳、数据根和用户确认的实例同时匹配才允许退场。 |
| renderer/components/layout/Layout.tsx:215–234、components/chat/SendBox/index.tsx:1090–1137、pages/conversation/index.tsx:32–76 | 群路由不得冒充有项目的会话，不借旧上下文或附件广播，切项目回包和重开时重验所有权。权限不能从 HashRouter 路径或“同窗口”推导。 |

**三类前端交付必须分开。** 原生单聊在普通路由接入常规 ChatLayout（`AionrsConversationPanel` / `platforms/aionrs/` 已按用户要求彻底移除，旧 `aionrs` 历史记录走只读 `LegacyReadOnlyConversation`）；TeamChatView 无协作槽，不能只判 teamSendMessage 为空。协作 Web 由源树 packages/swarm-web 输出三个受限文件并交 Rust 网关，原 A 的 /settings/webui、web-host 和远程偏好互不相通。桌面管理资源走 API-31 受信声明式视图，只有 DSL/组件白名单内能表达的完整版本才可热切；变更编译代码需整包重启，不能加载插件脚本冒充重载。

### 10.3 运行和回退

1. 受信主窗口特权最小化，文件、富预览、模型工具、扩展、网页与远程隔离。先核入口和每个资源，再投影最少字段；不接受 renderer 自称 system、本机 UID 或传可执行对象。记录 requestId、不可变操作 ID、主体、来源、作用域、运行/槽/代次、决定、原因、版本、时间和结果。管理操作、授权、停止、投递、工作区许可、结算、恢复、GC、更新均区分拒绝/受理/未知/最终事实。凭据、对话正文、搜索词、原始路径、命令参数与完整技能不进入审计、崩溃上报或反馈包。
2. 离线、原生、直派、群组和受限远程各有权限，不拿一个成功代表另一个。显式发起、停止、临时切换、取消、结果未知不是同一状态。执行先认领、确认有效授权再外发；停止分广播、收割、文件确认；GC 与发布均先有持久身份。慢 I/O 不持全局锁。仅保护范围、代码和证据均符合时才允许将模块接入真实路径。
3. 初次安装、升级、热重载和回退都记录当前/候选 build、签名、协议、库版本、资源摘要和活动对象清单。先验候选，再关新准入并出清，最后切换；未确认不得并发双写。停用不是卸载，重启不是重试。旧版恢复用已验证的独立只读快照和相容二进制，不碰新数据与用户文件。临时签名不等于公证、发布或生产验收。
4. 尚未证实：P-07 原窗，P-08 全能力，PEND-01 IM，受限 Git 解码、同根恢复、独立签名更新和 R-01 等价收益（P-04 已随 D-17 撤销）；未验证按阻塞项列出，不能静默减少能力。

### 10.4 合并前必须逐项追到的调用（候选）

1. 原生会话、队列、Team、SCM、计划和浏览器沿 A；显式直派、测试、委派、群与 Peer 走 Rust。调用主模型不等于可看管理配置。旧 UI 与 TS 调度进程不打包，纯 Office 与附件校验从 ui feature 拆开。
2. 独立轮不 JOIN 群表。比较一枝一派发一槽，冻结授权和实际模型不可混。旧供查询的历史 SQL 不可承担新状态转换。派发先记认领再外发，出站前事务必须提交；外部丢回执不重发。
3. 真实根停止 ≠ 所有同会话任务停止。父普通退出处理遗留子项，已批准热换由父槽接管，出清后再 CAS 移交。交接 ACK、partial、已停与已合并各有独立证据。恢复、后台入口、独立 CLI 和热换后新实例不得直接走旧 agent/slot 启动。
4. 声称 Rust 已接管前，应记录同一运行从原主窗口到 Rust 鉴权、事务、引擎、子进程、拒绝、停止、文件和冷重开读回的关联证据；CLI 自身、C 与协作进程分账。不得为验证改写原安装或原 C。

---

## 9. 审阅与执行边界（v1.4-design.1 修订）

以 [需求 v1.4](../.talking-us/20261213-1624-swarmbot-详细需求文档.md) 与 [设计](../.talking-us/20261213-1624-swarmbot-开发设计文档.md) 为准，历史实现见 §8/7。下列安全规则不依赖自选技能。

1. **构建与启动。** 按 §10 保留 AionUi 原宿主与私有数据根，不把 `ego-browser`、`ego-lite` 或 `ponytail` 纳入构建锁或必装清单。不得覆盖 dist、UI2、live 候选或个人宿主。
2. **两种读取不能混。** 只读树、变更、搜索走 Rust 内部查询，不借 `Workspace::open` 的建目录动作、`Workspace::locked` 的对账清理、`WorkspacePatch.preview` 的票据登记或 `Delivery` 的导出工件。切群、解绑或撤权即撤下旧内容。工作区 Git 不读越界父仓、全局配置、相邻仓或外部对象，不跑过滤器、钩子或远端；不将 Git 结果写入群聊、模型或发布链。Git 读取机制未过范围和资源验证时只关闭该来源，不能把单来源版本标为首期通过。
3. **写入原边界。** 仅所有者提出新的整份应用，旧票不携带用户未来授权。保存目录 dev/inode 不因普通群编辑刷新；换目录须明确重新绑定。短事务记许可，慢 I/O 在全局锁外，停止与撤权在发布前有最后一次核验。未决先核对，不删工件、不重写文件。普通自动合回、比较仅提案及 Markdown 另存分流。整树回收仍包括成员和手动工件，保留可应用、活跃、异常链接与未知项。
4. **安装与使用分开（D-17 修订）。** 不默认打包或安装 `ego-browser` Skill、`ego-lite` 浏览器与 `ponytail`，不改外部技能、软链、隔离标记或个人浏览器。用户通过 AionUi 原生 Skills 入口自选管理，未选时不检查、不要求提示词或回执。P-04/P-05 已撤销，不再适用专属加载或默认技能探针。
5. **升级与回退。** 新包与新守护进程核对能力、版本和实例后才开放操作；旧守护进程拒接新写，不杀未知进程。DB-06/08 拟 v4 迁移只在持有写锁且升级前提已核验时执行。停新许可、收口或隔离未决、核验备份、在独立根还原；不能用旧包接管 v4，不能用回退软件撤销用户已确认的文件发布。无许可不做升级、实装、真实模型、浏览器、外部 HTTPS、IM 或生产验证。
6. **结论分开。** 当前工作树以 `.closed-loop/tasks/live-execution/evidence/source40.sha256` 为源码基线；父 Git 项目不跟踪该目录。实包的首次安装、冷启、稳定/峰值内存、收口及首次使用按需求 §6.3 单列；已有 Iced 薄片、状态测试和离线 SQL 计划不代替同机真窗验收。

**待实施约束。** 以当前设计 §12 为准；以下只涉及检索、版本和发布安全：

- 目录可绑定不代表允许浏览。Git 只在本人主动打开后从已核根 FD 读取受限字节；受保护名称、同卷别名、故障时的范围和大 pack 解压按 §4。已读文件和可发布补丁不是同一种资源。未验证 gix 的离线依赖与实际访问范围，禁止退回自动发现仓库的工具。
- 历史查询不复用单群尾流过滤，不在持久库另建搜索副本。DB-05 以实际消费行推进；应用内失权信号即时遮蔽，其它写者变化在可见期间复核。1 群 3 行的只读走查不能证明跨群容量。
- 不用 PUBLISH 队列串行所有状态读取。确认遵守 DB-06 的尝试、许可与收据规则；旧行 seq=0 单独核账。GC 与申请互斥，不能在锁里做扫描/删除。存量未知、同根争用、授权变化和停止优先级未经隔离验证前，不接新手动发布。
- v4 只增加 DB-06 的确认列；v5 另按 DB-09～12 验证。新旧写者不混跑。保留受控 CLI 的认证、支出、权限与运行证明，不改个人 CLI、原插件或账号设置。

## 0.8 Iced 本机工具增量

只读探测与实际模型执行分开。无 swarm.db 的桌面首帧异步检测；按桌面 PATH 与常用用户、fnm 默认安装、系统目录匹配。只执行已识别安装的固定版本参数；按包名或厂商发布信息比对，Cursor 同日不同构建不猜测先后。原生程序、npm 包和 Cursor 版本目录各自核验，不执行远端安装页正文。逐项升级由桌面按钮发起，重验目标并排他，结束后重读。npm 先在临时前缀安装、启动、核版本，再在同一卷交换包目录；Cursor 只切换 cursor-agent 链接。来源、安装结构、权限、网络或版本任一不符时不宣告成功。不会自动安装缺失工具、自动登录、切换付费渠道或扩大模型执行权限。此处为现行桌面增量，不表示 AionUi 迁移已实施。

## 8. 本机受控订阅模式

**本机候选 live-40。** 启动入口为包内 `SwarmBot.app/Contents/MacOS/swarmbot-ui --data-dir <独立绝对路径> --codex-bin <官方原生程序绝对路径>`；无参数双击仍是原离线入口。写回另需同包独立引擎，参数和恢复步骤见包内《使用说明》。切勿复用原插件 socket、数据库或日常应用数据。请先用独立测试仓库，选中的文件内容会随任务发送给 Codex。

**订阅检查。** 只允许本机 ChatGPT 登录的 Pro Lite、Plus、Pro；实测仅 Pro Lite。主窗口须存在，次窗口须明确返回（允许 null），任一非空窗口用量须低于 80%，明确过期拒绝。还要求 `individualLimit=null`、未触发支出控制或限额、非无限额度且无付费余额。内置请求和流重试均关闭。检查通过不代表以后不会限流；不会尝试其他 Provider、API Key 或付费备选。

**读回与恢复。** 聊天、全文、运行收据和 Markdown 显示发言时记录的模型；失败记录无模型时不猜测。派发和拓扑的对比模型代表目标。重选同成员时丢弃旧响应。可恢复失败只替换指定运行，回程须原成员且来源仍有权；替换后遇到预算等不可恢复错误，保留兄弟结果并据实收口。

当前源码在 0.8.0 离线基线上新增显式选择的真实模式，不替换既有 dist 包。适用于本机 macOS / APFS；启动时另选私有数据根。未推送、未部署，不表示早期设计的全部平台已上线。

**启用条件。** 只接入本机已登录、签名通过的 Codex 原生 CLI。以独立 HOME、清空继承环境、Seatbelt 和 stdio 启动临时 app-server。登录信息不经命令行，不跨 Provider；不执行插件、Shell、自定义命令或模型工具。逐次核对认证响应、模型、额度结构及支出状态；只接受受支持订阅且有效窗口用量低于 80%、无可用付费余额、未命中限额。不能证明时拒绝，禁止回退 API Key。

**引擎边界。** 七类均做本机健康检查；Codex 已在 Pro Lite 上实跑。Claude、Pi、Cursor、OpenCode、Antigravity 和 ACP 宿主即便可发现，登录文件线索不等于在线授权。未验证免费额度、权限隔离或 ACP 握手的引擎一律不可运行；没有跨引擎实跑结论。

**写入边界。** 仅经群绑定、逐轮确认的 agent/full + workspace_write 可以提议文件修改。需使用独立启动的 zerogrokd 副本，不连接原插件；核验同 UID、build ID、数据库和沙箱位置。固定 internal-stage 只处理私有 part-* 文件，宿主在停止锁内由一次性 UDS 校验挑战和载荷授权。原目录只由 SwarmBot 按 APFS 三路合并结果写回。比较只留补丁。冲突、禁改或门禁失败保留可检查差异；未证明结束不释放同根写锁。

**操作。** 在群聊选择「对比」和成员，核对模型；如需编辑，点「授权工作区」并逐项核对相对路径。提交后用 F6 查看协作拓扑、工作区补丁或失败报告，F7 查看收据；原模型恢复不等于整轮重跑。不要删除未决意图、手工修改回执或在真实数据上重放故障用例。

## 7. v0.8.0 桌面离线交付边界

macOS 14+、Apple Silicon、APFS。本地执行 bash macos/build.sh 加绝对输出目录，使用锁定依赖、离线缓存、独立构建两个 release 二进制。临时签名只供本机使用，不是 Apple Developer ID 公证。双击 SwarmBot.app，显式初始化离线助手；首次写入按需启动同包守护进程，关窗不等于停轮。升级前确认没有运行任务并安全关闭旧进程，不让两版共用在写的数据根。

首次升级到 schema v3 不支持原地降级。详见 [使用说明](使用说明.md) 与 [恢复规则](database.md)。

Iced 原生视图，不依赖自有常驻 Node、WebView 或 Electron。使用独立 Rust 宿主和私有 SQLite；不加载、修改或依赖原插件。离线子进程在读取输入前安装 Seatbelt 并清空环境，无法访问真实工作区；仅宿主执行明确授权的交付。比较为确定性文本策略，未上报的 Token、工具、步数和登录态不得造值。Peer 只开放根规划到成员一层，检查名单及 8192 字节交接限制。未开启任意成员嵌套、真实 CLI、自定义命令或付费模型。WebUI 默认关闭，必须预配可信 HTTPS 代理；无已授权身份和投递 ID 不开放 IM。

> 下方为原设计与历史切片。现行范围以本节和最终验收清单为准。

---

## 1. 权威文档与现状

| 路径 | 当前基线 |
|---|---|
| [docs/api.md](api.md) | v0.7.1-group-submit-watch；§7 私有 UDS、按群发送和进度追踪 |
| [docs/database.md](database.md) | v0.7-iced-ui-slice；§7 群与成员批读，保留 v1 账本 |
| [docs/project-notes.md](project-notes.md) | v0.7.1-group-submit-watch；§6 两个原生程序、隔离与启动边界 |
| [docs/features-and-regressions.md](features-and-regressions.md) | v0.7.1-group-submit-watch；§5 最小窗口验收与 V-05 未放行项 |
| [需求 v1.0](../.talking-us/20261211-1029-swarmbot-详细需求文档.md) / [开发设计 v1.1](../.talking-us/20261211-1148-swarmbot-开发设计文档.md) / [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md) | 历史需求与设计原样保留只读；最小 Iced 窗口与 Rust 离线执行链已在 `src/` 本地实现，未提交部署 |

历史 [开发设计 v1.0](../.talking-us/20261211-1117-swarmbot-开发设计文档.md) 原样保留，不混用旧版与新版权威契约。当前工作区已落地本地未提交的最小 Rust 离线执行包（`swarmbot v0.1.0`）；生产数据目录初始化、原插件导入、远程绑定、正式签名与发布均未执行。

## 2. 运行拓扑及数据所有者

| 组件 | 拟承担职责 | 不跨越的边界 |
|---|---|---|
| Renderer / preload | 现有 React + HashRouter 桌面和 WebUI 复用 UI；新增一级「多 Agent 协作群组」、单流群聊、右侧拓扑抽屉 | 无 Node、无后台凭据、无裸 IPC；桌面通过固定 Main 调用，WebUI 通过同源 HTTPS，iframe 只用限权 MessagePort |
| Electron Main 所管的 SwarmBot Service | 唯一业务写宿主，负责 API/IPC 权限映射、任务编排、审计和独立存储；以专用本地工作线程运行阻塞型 SQLite/文件操作（控制任务不因普通读取排队） | Worker 不是额外安全边界；对桌面不启用回环令牌；远程网关未配置则不开放新 HTTP 入口；同一真实数据根只允许一个 SwarmBot 写宿主 |
| AionUi WebHost / AionCore | WebHost 在可信 HTTPS 入口下处理原生与新增 HTTP/流，AionCore 继续提供原生会话、认证、通道与 Team/Office/Cron | 零改 AionCore，不读写其库；复用上游普通接口不等于可绕过身份模式或代理认证；IM 桥当前禁用 |
| ZeroGrok BotRouter / `zerogrokd` | BotStore 与既有外部 CLI、Peer/CoW/工具门禁复用；守护进程按独立目录 UDS 启动，负责进程树、槽位、合并与执行收据（新扩展待证） | 不将群/项目 ID 等同于执行轮次；权限、取消代次及上下文本轮携带；未经探针不能声称既有 UDS、锁和槽位已为 SwarmBot 覆盖所有适配器 |

数据权威边界：群、轮次、消息、审计由 `swarm.db` 持有；独立 Bot 配置由 BotStore 持有；进程存在、实际合并与收据由执行边界持有；WebUI 登录态由原生认证持有。SQLite 与文件、守护进程不共用事务，异常按 DB-01/03 对账。

## 3. 隔离与运行红线

1. **原插件零写入（D-04）**：`~/.gemini/config/plugins/zerogrok` 与 `~/.gemini/antigravity/plugin_data/zerogrok` 均为保护区。独立数据根、读取文件和授权工作区须按真实路径、卷与目录身份复核，防止别名或父子重叠。禁止读入原 `pluginEnabled`、创建锁/临时文件、后台自动迁移或修改安装。独立应用不加载 `src/hooks/{pre-invocation,stop}.ts`、`src/overview/{cdp-bridge,overview-widget}.ts`、`src/mcp/updater.ts` 与 `bin/zerogrok.mjs`；禁止原宿主 transcript/CDP 作为依赖。
2. **外部 CLI 不是宿主进程**：`0600/0700` 不是同 UID 隔离。不给模型子进程 Swarm 应用状态、内部令牌、原插件配置、其它 Provider 凭据或可直接发起宿主操作的权限。执行时验证真实授权工作区和路径规则；CoW 只提供写入副本，不等于 OS 读写限制。SwarmBot 的可写维护、手动补丁应用、自动备援、测试派发都须受同一工作区围栏；OS 级 profile 与适配器兼容性须在 V-02 证实，无法覆盖的运行模式 fail closed，不把关闭 Seatbelt 的兼容模式当安全等价。该保证只覆盖 SwarmBot 启动并控制的子进程，不等同于可防任意同 UID 本机程序或用户选择的其它宿主执行；系统用户、OS 与明确授权的宿主是信任边界。保留原插件未注入 Swarm 策略时的行为。
3. **Electron 子进程**：ZeroGrok `router.ts:4512`、`adapters/acp.ts:170` 使用 `process.execPath` 的前提是普通 Node MCP 进程；Electron 不能把 GUI 可执行文件当普通 Node 盲启。本机 Node 使用批准的版本；Electron RunAsNode 备选须核对发行版能力、签名和资源实际路径。仅内部 `peer`/`acp-runner` 用 `nodeExecSpec`；外部引擎剥离 `ELECTRON_RUN_AS_NODE`、`PREBUILDS_ONLY`、`SWARM_*` 内部信息和其它 Provider 变量，不影响未注入的 Antigravity 运行路径。AionUi `backend-launcher.ts:224–231` 说明 `PREBUILDS_ONLY` 会干扰 Cursor ACP 握手。
4. **WebUI、抽屉、IM**：`--local` 的普通原生路由不能当作强认证。AionCore `/api/auth/user` 强校验会话但有 20 次/分钟/用户限制；不把所有非 200 变成 401。网关登出必须先撤销租约、关掉旧流；HTTPS 与既有原生路由的鉴权边界未验前，用关闭开关降级。抽屉不同源权限，只通过版本化限权端口。IM 不使用同 UID 可读的 `bridge-runtime.json` 发现令牌；PEND-01/V-04 前不得启用。
5. **取消与工作区安全胜于 UI 状态**：会话取消的唯一键是轮次执行 ID，不是群/仓库。先记录停止意图、阻止新启动/热替换，守护进程收割并判定最后一个合并，再报告已停止。任何无法确认的写回结果进入对账且阻断受影响工作区新的可写运行。独立应用与原插件不同 store/锁不为双方的同一工作区提供同步承诺；若同时使用同一真实目录，应避免并发写，SwarmBot 不宣称跨实例安全合并。
6. **SQLite 零外键，接管点与门禁**：所有运行引用由服务端验证并维护；继承 `warm-pool` 失败清理 abort 监听、`mark_slot_running_tx` 的运行状态/活跃 run/fencing 检查、备援 permission rank 与 `callChain` 防环、500 条按整树淘汰等 ZeroGrok 防线。新增轮次权威不能只靠内存布尔值或工具白名单。

## 4. 源码、运行证据和构建入口

| 证据类型 | 版本 / 位置 | 证明范围 |
|---|---|---|
| READ | AionUi `e108b6b56b1a6eb99a00904878d0582f657b2908`、AionCore `503a87199eb978790ca77675b39c84b241535bf3`；AionUi `package.json` 配 `aioncoreVersion: v0.2.2`、Electron `^37.10.3`、Node `>=22 <25`、`better-sqlite3 ^12.4.1`、React 19、electron-vite 5 与 Bun。 | 依赖声明和脚本真实存在；不等同实际二进制/ABI 或原生依赖安装成功。 |
| READ | ZeroGrok 本地 HEAD `3dd6d4a6a20fafee3569330d4eca6cba99b0fb17`，包名版本 v0.1.6；`router.ts:597,1553,5127,5641`、`runtime.ts:459,753,1359`、`merge_queue.rs:799` 附近。 | 原生取消按会话全树；Peer 可覆盖 cwd；现有工具以 project/run 为主；合并有围栏检查与回滚路径，但未证明跨取消/崩溃的原子回执。 |
| 原 v1.0 的历史 RUN 记录 | Apifox Electron 37.7.0 / Node 22.20.0，加载 ZeroGrok `dist/mcp/runtime.mjs` 并调用 `bots_create/list_bots`。 | 仅原文记载的加载结果；原隔离探针目录未发现，产物与当前 HEAD/目标打包未绑定。不能据此宣布原生驱动、七类 CLI 或签名包就绪。 |
| 本轮机制 RUN | Python SQLite 3.53.3，空内存库读取文档 DDL / EXPLAIN；未建应用库。 | DDL、索引计划/零外键；不推断生产数据量时延或者 Electron 所带 SQLite。 |
| 部分通过 / 待验 | V-01 编译、包内 SQLite 与 arm64 包已证，完整宿主冷启动及 Swarm 对接待验；V-02 执行边界、V-03 HTTPS 与认证、V-04 真实通道待验。 | 见 [回归清单](features-and-regressions.md#4-探针门禁与证据记录)，未跑不报通过。 |

- AionUi 构建在隔离副本按锁文件安装；先 `bun run package` 验证 renderer/main/preload 编译，再定向构建 Apple Silicon 包。上游 `npmRebuild=false`，普通 Node 模块不能直接装到 Electron：打包前必须针对目标 Electron 定向重建 `better-sqlite3`，打包后以真实 `.app` 可执行文件验证 ABI。不要把 `bun run build`（上游默认 mac 双架构）当作窄探针。运行、签名或仓版本变了就重新核验，命令与证据见 §4.1。
- 上游 AionCore 查找顺序为 `AIONUI_BACKEND_BIN`、资源内 `resources/bundled-aioncore/darwin-arm64/aioncore`、系统 PATH（`binaryResolver.ts:71–93`）。验收必须核实**实际启动**二进制匹配锁定来源，不接受 PATH 悄悄换版本。SwarmBot 守护进程拟放 `Resources/bin/zerogrokd`，验证资源非 asar 内不可执行路径、arm64、执行位和签名。
- 启动由 Electron 桌面和 `--webui` 无窗口启动同一服务初始化器，`--resetpass` 不创建执行服务；`packages/web-cli` 的其它独立运行方式若未接入明确不提供 Swarm 执行，不默默双启同库。启动失败不影响原生对话（远程主机须安全降级）。现有 `before-quit` 总限 10s，SwarmBot 收口设计预算 5s：停止接单、关闭订阅、发出已受理轮次收割请求并尽力 checkpoint；超时记未对账，不声称所有合并/进程已结束。再次冷启动先核对轮次、批次和清理状态。

### 4.1 V-01 隔离探针（2026-12-11 12:15–12:26 +08:00）

| 项 | 实测结果与边界 |
|---|---|
| 宿主和锁 | macOS 27.0.1 (26A434)，arm64/APFS，Xcode 27.2 (27B52)。AionUi checkout `e108b6b56b1a6eb99a00904878d0582f657b2908`，tree `bf972b86281d4a7a2cc51e65e802e42dcb9b037f`；`bun.lock` SHA-256 `e3f79c54c0d5b786e1a2689557aabac67696e602cd17e8d35cf236f999e98039`；前后值不变，隔离源码跟踪文件无差异。Bun 1.4.5、构建 Node 22.23.3。 |
| 安装与编译 | 首次 `bun install --frozen-lockfile` 的 Electron 下载公网连接超时；核对官方 `SHASUMS256.txt` 取相同版本 arm64 zip 到隔离缓存后，同一 frozen install 通过（21.62s），`bun run package` 通过（29.01s）。未改锁、系统代理或产品代码。 |
| Electron / 原生 SQLite | Electron 37.10.3 内置 Node 22.21.1，模块 ABI 136。默认 arm64 包虽生成，包内 better-sqlite3 12.8.0 还是 Node ABI 127，加载报 `ERR_DLOPEN_FAILED`；原配置 `npmRebuild: false`。以已锁 `@electron/rebuild@4.0.4` 的 CLI，在同隔离树执行 `--only better-sqlite3 --force --version 37.10.3 --arch arm64 --module-dir <隔离源码根>`（2.04s），再打包。实际修正包 Electron `ELECTRON_RUN_AS_NODE=1` 成功加载 native addon，SQLite 3.51.3；空库 10 张表、零外键和 Q1–Q5 八分支均通过。 |
| 定向包 | `bun run build-mac:arm64 --skip-vite` 重建后退出 0（78.86s）；AionUi 2.2.2 arm64 `.app`、DMG（约 271 MiB）、ZIP（约 275 MiB）生成；`codesign --verify --deep --strict` 通过，签名是 ad hoc（**未公证、未发布**）。构建脚本固定 `--publish=never`。可变 AionHub `dist-latest` 至少记录本次 index SHA-256 `70b77aade1f3df761f5375367498f1c7cc630741597e21c8e6f247a477142a16`，不声称整个包已实现可重复构建。 |
| 实际 AionCore | 已审源码用 `503a87199eb978790ca77675b39c84b241535bf3`；本次 AionUi 下载的是官方 [v0.2.2 release](https://github.com/iOfficeAI/AionCore/releases/tag/v0.2.2)，标签提交 **`47e66d0d151123e973b3fd1e77afcb5671b3f8c5`**。arm64 归档 SHA-256 `70c50b84be9e17ba574a2c74370e6d57a267f44bdd6ecf641740cf220737d5cb` 匹配发布元数据；归档内二进制与包内均为 `04404864ca622159ffcc79ef9cb468e82fc820b91f16d565c5a5efdb0b0c4cb1`。在 release 提交静态复核得到相同的 /auth/user 限流关键路径和 ACP 文本请求形状；V-03/V-04 仍须使用实际运行版本验证。 |
| 冷启动 | 独立启动包内 AionCore，用全新数据目录、回环监听和外部保护：约 0.7s 起服务，`/health` 和 `/api/auth/status` 均 200。完整 Electron `--webui` 冷启动（基线与修正包，临时 HOME/userData，保留 Chromium sandbox）均未就绪：外部保护下 Chromium GPU/Network 子进程日志报 `sandbox initialization failed: Operation not permitted`，进程 SIGTRAP 退出。未用 `--no-sandbox`、未触发真实 GUI 或原插件。不能由此推断无外层隔离的宿主必然启动失败，也不能标记完整冷启动通过。 |

探针路径：`/private/tmp/swarmbot-v01.uMSebl`（本机临时目录）。构建/重建输出在 `logs/pipeline-retry.log`、`logs/rebuild-pipeline.log`、`logs/arm64-rebuild.log`；包内 SQL 在 `logs/packaged-sqlite-final.log`；修正包冷启动在 `logs/probe-rebuilt.log` 与 `logs/rebuilt-cold.log`。修正包 DMG SHA-256 `fbaedccb6ec7f0487b3708b6cb9a27e35585ba551642e08531b78d40531d929d`，ZIP `397a0ce62cc6ae5404bc0744072c01aa2d0e9d905e9a908c21bf3cc5d7ed6c47`。探针进程已收口；没有安装入 `/Applications`、没有提交、推送、部署、模型调用或真实 IM。未集成 ZeroGrok/zerogrokd，未做 Swarm 挂载点验收。后续在专用 GUI 测试账号或 macOS VM 保持 Chromium 自身 sandbox，隔离用户目录后重验完整冷启动。

## 5. 变更与恢复

- 先做目标版本探针和原生入口回归，再开发有依赖的功能；设计不是适配器或远程变更授权。更新共享引擎应由明确的构建版本输入验证，原 Antigravity 源码基线或本机安装目录不随文档变化。
- 关闭功能开关仅停止新入口，不代表已启动 CLI 自然停止；异常时以轮次对账关闭执行和写回，不要删除 SQLite 或引擎库来消除错误。回退/恢复按照 [数据库 §5](database.md#5-迁移备份与回退)；需确认恢复点与备份包含匹配的数据库、Bot 配置与引擎收据。发布和生产验收均不在本轮。

## 6. Iced 本机执行边界（最小 Rust 执行进程已实装，真实 CLI 仍硬性关闭）

对应 [Iced 执行链 v0.1](../.talking-us/20261211-1431-swarmbot-Iced群聊执行链-开发设计文档.md)。Electron/Node/iframe 与 V-01 为历史基线。2026-12-12 本机未提交版本包含最小 Iced 窗口、Rust UDS 守护进程及离线替身；真实只读 ACP、热换和真实 CLI 均未开放。

- **分离构建**：`cargo build --release --locked --offline --bin swarmbot`（SHA-256 `3f96d5360775b8b7978b81cefffb8bb095838d9b9f32254cd66657903119d6e9`，`otool -L` 仅 libiconv 和 libSystem）与 `cargo build --release --locked --offline --features ui --bin swarmbot-ui`（`923de6ff29aa2556300b0cd2b4ce521db91fffd91a342f23b78f9c4f4e1101d6`）。Iced 仅由可选 ui 引入。临时包签名后的哈希另记于本轮验收目录 `/private/tmp/swarm-fix.ZcfWQ6/bundle.sha`，不可混用。
- **启动**：窗口仅允许启动同目录的 `swarmbot`，不接受 `--daemon-bin`（仅 Rust 集成测试通过配置指定路径）；`swarmbot-ui --data-dir <独立绝对目录>` 不会自动启用执行。建群需该目录的 `bots.json`。仅隔离验收加 `--allow-offline-stub`，可配 `--offline-hold-until-finish`；已有 daemon 不由窗口升级权限。首次写入或点击连接才按需拉起独立会话，关窗不停止任务。手动关闭用 `swarmbot client --data-dir <同一目录> --op Shutdown`。可选 `--verify-log` 须为数据根外的新绝对文件路径，默认关闭，记录组字长度、行数、事件、轮次标识和错误码，不记输入原文。

- **唯一所有者与 UDS 边界**：`swarmbot daemon` 持独立数据根 `flock` 独占写锁与私有 `runtime.sock`（根 `0700`、库/锁/socket/产物 `0600`、`FD_CLOEXEC`、`getpeereid` 校验同 UID、5s 连接超时、64 并发限额）；同时基于 `HOME` 与 `getpwuid` 拒绝指向/包住原插件保护目录及非系统中间/目标/WAL 符号链接。子进程经 `env_clear()` 仅传白名单最小环境与隔离 `HOME`/`TMPDIR`，实测 `lsof`/`ps eww` 零泄漏 `swarm.db`、`runtime.sock` 或宿主环境变量。
- **离线替身与真实 CLI 红线**：仅在显式 `--allow-offline-stub` 且目标 Bot 为 `agent="offline_stub"` 且无 `customCommand` 时允许执行；否则在 `SubmitTurn`、启动对账及 `check_permit_fence` 三处均确定性拒绝并返回 `EXECUTION_GUARD_UNAVAILABLE` / `POLICY_REVOKED` 且写审计。原 Antigravity 插件目录与 `../ZeroGrok` 零写入、未触动。
- **macOS XNU 进程组收割实证陷阱**：独立审查 C 探针实测证实，当进程组组长 `job` 提前退出处于未回收僵尸态时，macOS 上 `proc_listpids(PROC_PGRP_ONLY)` 仍返回该 PID、`proc_pidinfo` 返回 0，且 `kill(-pgid, SIGTERM/SIGKILL)` 返回 **`EPERM`**（而非 `ESRCH`）；同时存活孙进程 `leaf` 在组长退出后会被重挂至 PID `1`（`ppid` 变为 `1` 而 `stamp` 与 `pgid` 不变）。`os_proc::drain_verified_tree` 已在发信号前后与 `EPERM` 分支先 `child.try_wait()` 回收僵尸组长，并以 `matches_live_stamp_and_pgid` 核验剩余存活后代定向收割、按 `identity_gone` + `proc_listpids` 空集确认出清；已在 `verified-4-zombie` 及 `v05_contracts` 僵尸重挂单测中实测通过。
- **入口清单与门禁状态**：本地实现包含 `swarmbot` 下的双二进制、桌面客户端与定向测试；未修改原 ZeroGrok、AionUi/AionCore 或原插件；未提交、推送或部署。V-05 真实入口离线机制验收已通过，但完整产品放行尚未闭合，V-02/V-03/V-04 均未放行。
