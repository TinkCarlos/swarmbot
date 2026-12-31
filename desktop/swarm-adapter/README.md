# SwarmBot 单轮适配器

在 desktop/swarm-adapter 运行以下命令。

```sh
node build.mjs
node check.mjs --versions
```

构建和自查使用上级 node_modules 的 esbuild，本次为 0.28.2。去掉 --versions 可跳过本机 Pi 和 Cursor 的版本探测。运行只需支持 Node 20.3+ 的 Electron、对应的原生 CLI 及已有登录。worker.mjs、pi-ask-guard.mjs、pi-bridge.mjs、ZeroGrok.LICENSE 应同目录放在 asar 外的真实文件系统。Pi 由独立进程读取守卫与桥接扩展。源码基于 ZeroGrok 3dd6d4a6，保留 TinkCarlos 的 MIT 许可，构建产物也带许可文本。

## Rust 调用

- 每次运行启动一个进程。设置 ELECTRON_RUN_AS_NODE=1 和 SWARM_DATA_DIR（当前用户拥有的独立 0700 绝对目录），工作目录由 Rust 选择。把 worker.mjs 绝对路径作为 Electron 唯一脚本参数。
- stdin 写入单个 UTF-8 JSON `{bot,prompt,sessionId}` 后关闭。bot 按 BotConfig 传入，必须有 id、agent、enabled=true、permissionMode。可选字段无值时省略。prompt 由 Rust 组装，systemPrompt 由适配器添加。routingPrompt 供上游分工。sessionId 仅校验，不恢复 CLI 历史。
- solo 不需要持久化 Bot。上游按选中的工具构造临时 BotConfig，权限固定为 chat。协议没有 kind 字段，worker 无法自行区分 solo 与显式授权的 Bot。
- 默认 stdout 只写一个 JSON，成功为 `{"ok":true,"text":…}`，失败为 `{"ok":false,"error":…}`。以 ok 判断业务结果。请求上限 8 MiB，CLI stdout 上限 4 MiB。部分工具使用 argv 传提示词，还受系统参数长度限制。错误不会回显原始 stdout、stderr 或命令预览。
- 工作台在脚本路径后传 `--activity` 时，按行读取零到多条 `{"activity":…}` 和唯一结果。工具名和计数来自已识别的结构化事件，不含工具参数、输出或思考正文。结果可附带 `telemetry`，未采集的字段不补零。健康和目录探测保持单 JSON。
- Rust 为每次调用建立独立进程组，CLI 继承同一组和固定目录，停止、超时或关闭时由 Rust 收口本组。不能保证自行创建独立会话的外部后代进程也同时退出。timeoutMs 和 idleTimeoutMs 支持 0 或 1000 到 3600000 毫秒，省略或 0 不启用，空闲以 CLI 输出活动计。

## DSH 对话与代理执行

macOS 官方 DeepSeek Harness 由应用包内的 CLI 启动，不采用 PATH 中的同名替代脚本。每次探测和执行均使用私有临时目录，工作区 .env、用户 headless 插件和技能不参与这一调用。只支持内置 headless 模型目录和官方 API 路由。安装、检测可用与模型实际回复分开判断。

- 启动环境已有 DEEPSEEK_API_KEY 时，继续使用启动方式。也可用 SWARM_DSH_CREDENTIALS=launch 关闭本机存储复用。没有启动密钥时，默认让 DSH 自己的 credentials-local 服务读取本机管理的 API Key。SwarmBot 不解析凭据文件。
- dsh-chat.yml 保留只读、无工具、无项目指令等限制，同时关闭辅助标题模型与会话日志附带上传。dsh-credentials.yml 仅在本机存储模式生效。未打开账号登录或网页登录。旧格式必须先由用户在 DSH 内完成迁移。
- 运行 `node check-dsh.mjs` 检查当前已构建 worker 的两种配置。可追加参数指定包内 Resources/swarm 目录。检查不发模型消息，真实推理需从桌面入口另行授权。
- 只读、规划和询问模式均无工具。需要实际编码时，在本机 DSH Bot 的「模型与权限」中选择「代理执行」，并从绑定 APFS 工作区的会话发起任务。DSH 按角色说明自行判断任务是否适合执行。难度由指令约束，没有程序级难度分类。
- 代理执行保留独立的 headless 配置，仅加入单次授权的 `mcp__swarm__workspace`。DSH 在隔离副本中运行离线 Bash 命令，每次从项目根目录开始，单次限 30 秒。命令进程使用独立的临时 HOME 和环境，无法访问 DSH 凭据服务或联网。DSH 不提供完全访问、外部 MCP 配置或转派。工作区中仅放获准交给模型的代码。
- 所有 DSH 变更经现有串行合并队列生成待审补丁，包括群聊选择自动合并时。运行 `node check-dsh-workspace.mjs` 验证 DSH 启动、工作区工具发现、离线命令和越界拒绝，不发送模型请求。

## 权限和选项

| 工具 | chat 限制 | 模型外的选项 |
| --- | --- | --- |
| pi | 禁用工具、MCP、自动发现扩展及项目批准，显式加载守卫 | thinking，cursor/ 模型可传 PI_CURSOR_CONTEXT |
| cursor | ask 模式，sandbox enabled，不自动信任目录 | 用基础模型名加推理等级、上下文、fast 或 standard |
| codex | read-only、ephemeral、禁用 hooks | 推理、上下文、default / priority / ultrafast |
| claude | plan、空工具列表、strict MCP | effort |
| opencode | build 的工具权限全部 deny，禁用项目配置 | 通过模型变体传推理等级 |
| antigravity | plan、sandbox、strict，拒绝命令、写文件和 MCP | effort |

支持 chat、plan、ask 和明确指定的 agent。ask 没有交互审批通道。Rust 在组内分工时按群主同伴名单过滤可派成员，Bot 直聊可指定已存附加模型；worker 只接收解析后的执行配置。禁止 full、自定义命令、额外参数、ACP、CLI 会话复用、预热池、自动回退、令牌预算和额外系统 Seatbelt 配置。工具权限依赖相应 CLI 实现，未提供额外 OS 级沙箱。CLI 登录与本机配置沿用原目录，环境只保留系统与本工具配置路径，不转发 API 密钥、Electron 开关或插件数据根。只靠环境密钥的登录可能不可用。Cursor 若要求信任工作目录，需通过原 CLI 确认。没有模型目录探测或自动换模型，原生 CLI 是否接受具体模型组合需实际运行确认。
