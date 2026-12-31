# SwarmBot v1.4 · 阶段 2B 后端交接

## 给 Web 接入方

端点是 `window.swarm.review(op, body, intentId?)` 对应的现有 bridge 入口；用现有 `REVIEW_OP_MAP` 的小驼峰键。桥接层把 `intentId` 从 body 移到 UDS v2 外层。下面列的是 Rust wire 成功响应的领域字段；`ok` 和 `requestId` 属于外层，Web 经 `normalizeReviewResponse` 从 `reply.data` 读取领域字段。错误使用 `{ok:false,requestId,code,error}`，不要把读取失败当作空结果。

| UDS v2 op | 成功响应 / 接入提示 |
|---|---|
| `ListFiles` | `{binding,entries,next,complete,skipped}`；根 `parent:""`；条目 `{relativePath,kind,version}`。`binding` 为 `{groupId,bindingEpoch,directoryIdentity}`。 |
| `ReadFile` | `{kind,version,sha256,text?,next?,incomplete?,truncated,reason?}`；优先回传上一步的 `binding` 和条目 `version`，Office 是不完整的纯文本。 |
| `PrepareAttachment` | `{binding,attachments}`；单 `path` 额外返回 `attachment`。发送用 `attachments`，不要把预览文字当路径提交。 |
| `PrepareWorkspaceScope` | `{binding,paths,totalBytes}`；只校验并统计真实前像，不回传前像字节，不等于授权写入。发送时传 `workspacePaths: paths`，服务端会重读。 |
| `Changes` | `{items,next,complete}`；每项 `{runKey,dispatchId,botId,slotEpoch,modelKey,senderModel?,anchorSeq?,originalStatus,publication,availability,revision,files}`。文件行数取 `files[].counts`；相同 SHA 也按 `runKey` 区分。 |
| `ReadChange` | 传原 `runKey`、`revision`；`raw` 回 `{mode,text,next,length,revision,sha256}`，`lines` 回 `{mode,revision,oldExists,newExists,oldLength,newLength,side,offset,text,next,mapping}`，`lines` 须指定相对路径。 |
| `GitChanges` | `{binding,snapshot,entries,next,complete,limited}`；条目 `{entryId,section,path,status,sides,comparable,reason?}`。不生成补丁。 |
| `GitSides` | 传本批 `snapshot/section/entryId`；返回两侧字节窗口与行映射。跨批键作废；冲突详情从清单的 `sides.conflictStages` 判断。 |
| `WorkspacePatch` | `prepare` 回 `{runId,patchId,revision,sha256,changedPaths,originalStatus,canApply,reviewId,expiresInMs,applySeq}`；`confirm` 与 `status` 回 `{runId,patchId,publication,applySeq,deduplicated}`，查旧代次还可能有 `currentApplySeq`；`discard` 回 `{runId,discarded}`。群轮用 `groupId+turnId`，独立轮用 `directTurnId`，都带 `runId`。确认超时只查原键；普通撤票、状态查询不排在发布锁后。 |
| `ReadSnapshot` | `{group,revision,lastReadSeq,latestSeq,activeTurns,recentTurns,selectedTurn,recentMessages,watchedMessages}`；指定 `turnId` 时 `selectedTurn` 带轮次、派发和运行。 |
| `ReadHistory` | `{items,nextCursor,truncated,revision}`；`beforeSeq/afterSeq/seq/runId` 互斥，消息序号为十进制字符串。 |
| `ReadFailureReports` | `{reports}`；报告包含 `runId,dispatchId,botId,slotId,slotEpoch,classification,reason,replacementCandidates` 等。 |
| `ReplaceRun` | `{turnId,dispatchId,slotEpoch}`；Workbench 另有 `{slotId,runId,rootRunId}`。传当前失败运行及 `expectedSlotEpoch`；新 attempt 保持槽与树，`runId` 更新。Workbench 支持 `newBotId`（与 `botId` 不冲突）和 `revisedTask`；旧执行器不接受改写任务正文。 |
| `StopTurn` | `{turnId,status,stopId,cancelEpoch,revision}`；只走 `stop.sock`，普通通道拒绝。`stopping` 不等于进程已退出。 |
| `RunEvents` | `{rootRunId,groupId,turnId,nodes,streams}`；`nodes[]` 含运行、父运行、槽、代次、成员、状态及可选遥测；`streams[]` 为 `{runId,events,nextSeq,earliestSeq,hasMore}`，事件 `{seq,kind,atMs,payload}`。按各流实际推进的 `nextSeq` 更新 `afterSeqByRun`，不可用其它流序号补齐。 |
| `ReadDiagnostics` | `{records}`；最多 128 条，含时间、操作、结果码、耗时、条数，没有绝对路径、请求正文或票据。 |

`WorkbenchSnapshot.data.groups[]` 在适用时提供 `project`、`binding`、`activeTurnId`；Session 的工作目录身份仍是原格式 `dev:ino`。Session 消息按需携带 `turnId/runId/rootRunId/patchId/status/counts/changedPaths`，字段缺省表示没有证据或不适用。`WorkbenchSend` 支持 `publishMode`、最多四项 `attachments`、1～32 项 `workspacePaths`；没有显式冻结范围的产物不可借审阅确认扩大写入许可。

## 改动范围与实现取舍

- `src/runtime.rs`、`src/runtime/review.rs`：UDS 分派、停止通道、分页事件和诊断。修复分派不能在旧轮次进入停止仲裁前抢 SQLite 写事务：忙库回归原来错误返回 `STORAGE_BUSY`，旧轮次继续走原有停止栅栏与 `STOP_OUTCOME_UNKNOWN` 路径。
- `src/workbench.rs`、`src/workbench/{inbox,run,ledger}.rs`：项目绑定审计、群轮/槽/树/消息生命周期、封存与分支替换。`swarm.db` 是拓扑与发布回执归属；Session 是桌面展示投影。替换从同一槽开启新代次，不自动回放未知运行；写入替换强制 `patch_only` 并继承原范围。Codex 的 `workspace_write` 在宿主留存授权，worker 收原生 `agent` 档，而不是它会拒绝的宿主字段。
- `src/storage.rs`、`src/storage/{artifacts,delivery,delivery/review_apply,recovery}.rs`：接入 v5 工件来源、冻结范围、确认与故障恢复；没有改 DDL。
- `src/workspace.rs`、`src/workspace/{review,git_read,cow_sandbox,merge}.rs`：归属、差异/Git 分页、封存与确认；浏览不插预览记录、不改 `changes.patch` 和 Git index。
- `tests/review_contracts.rs`、`desktop/tests/unit/process/swarmBridge.test.ts`：真实本地协议、SQLite、APFS、Git 及 release 守护进程。S-06 用两个隔离运行复验原件同 SHA、`+1 −0` 且字节不变，未访问历史生产样本。测试使用隔离 worker、项目与测试库，不调用付费模型；不等同于实机 Electron 操作或真实模型验收。未改 renderer、bridge、preload，未提交、推送、部署或做生产验收。

## 最终实跑（macOS arm64/APFS，Cargo 1.97.1、Bun 1.4.5）

| # | 命令 | 退出码 | 实际结果行（摘录） |
|---|---|---:|---|
| 1 | `cargo build --release --offline --locked --bin swarmbot --bin swarm-terminal` | 0 | ``Finished `release` profile [optimized] target(s) in 28.99s`` |
| 2 | `cargo clippy --offline --locked --bin swarmbot --bin swarm-terminal --tests -- -D warnings` | 0 | ``Finished `dev` profile [unoptimized + debuginfo] target(s) in 5.05s`` |
| 3 | `cargo test --offline --locked --test review_contracts` | 0 | `test result: ok. 11 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 1.50s` |
| 4 | `cargo test --offline --locked --test workspace_contracts` | 0 | `test result: ok. 8 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.77s` |
| 5 | `cargo test --offline --locked --test attachment_contracts` | 0 | `test result: ok. 4 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 3.22s` |
| 6 | `cargo test --offline --locked --test cow_isolation_contracts` | 0 | `test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.45s` |
| 7 | `cargo test --offline --locked --test v05_contracts` | 0 | `test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.32s` |
| 8 | `cargo test --offline --locked --test product_contracts` | 0 | `test result: ok. 7 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 7.59s` |
| 9 | `cd desktop && bunx vitest run tests/unit/process/swarmBridge.test.ts tests/unit/process/swarmBridge.ipc.test.ts` | 0 | `Test Files  2 passed (2)`；`Tests  14 passed (14)`；`Duration  4.44s` |

初始 2A 的 Clippy 门禁报告两处参数超限，已将确认状态迁移和发布目录参数分别合并，未加抑制。Rust 补丁发布测试另验证 `starting/0` 恢复为 rejected、`starting/1` 无证明时保留 unknown、有匹配 pending/published 元组时仅补账不换文件 inode。
