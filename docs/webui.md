# SwarmBot WebUI：本机所有者、可信 HTTPS 反代

## 启用条件

默认关闭；守护进程重启不会恢复 WebUI。远程不能启动、续开、关闭或读出 Desktop 凭据。IM 没有可信渠道身份及原始投递 ID，始终禁用；不注册 ACP 入口、不写第三方配置。

1. 仅使用专用的 HTTPS 主机名（同源不能承载不受信的 Web 内容），配置链有效的 TLS 证书。HTTPS 反代为受信任本机组件，由 SwarmBot 所有者账户运行；只把请求发到该实例数据根中的 **`webui.sock`**。绝不能转发 `runtime.sock` 或提供可选上游地址。反代进程与同 UID 的其他可信本机程序位于同一信任边界；在同 UID 不可信子进程未证明不能读取数据根前，不要放行这些程序或开放远程。
2. 在该实例独立数据根（所有者、`0700`）创建普通、非链接、所有者 `0600` 的 `webui-proxy.json`：`{"origin":"https://swarm.example.test","proxyKey":"<用系统 CSPRNG 产生的 32 字节小写十六进制值>"}`。必须是小写 DNS 主机名、无路径，默认端口不写 `:443`，非默认端口需明写。密钥不是浏览器登录码；仅保存于上述文件和反代自己的受保护配置。不要放进命令行、URL、日志、版本控制。改变反代配置/密钥请先关闭再开启。
3. 配置反代检查正确的 Host，覆盖而非转发外部的 `X-Swarm-Proxy-Key` / `X-Swarm-Proxy-Proto`；清掉 `Authorization` 与不需要的 `Forwarded` / `X-Forwarded-*`。传入原始 `Origin`，不要把外部 Origin 改写成可信值。反代使用固定 Unix upstream，确保此虚拟主机不存在明文同路由。WebUI 不会监听 TCP 或 LAN；未安装上述文件/权限不对时，桌面开启请求失败且不绑定 socket。
4. 在原生桌面「远程访问」点「开启 WebUI」，通过配置的 HTTPS 页面输入桌面显示的**单次、120 秒**登录码。后端只有完整代理验证通过才提供网页及 API；“反代已联系过主机”只证明收到符合约定的认证请求，不是外部 TLS 证书/防火墙健康证明。外部实际访问前必须独立验证 TLS、路由、入口 ACL 和无绕过；缺少可信 HTTPS 链时不要启用对外访问。
5. 网页 Cookie 为 `__Host-swarmbot`、`HttpOnly; Secure; SameSite=Strict; Path=/`，单所有者单会话、绝对时限 1 小时。网页退出、桌面关闭、重新开码或守护进程退出都会撤权；已获准交给运行时的轮次不会被浏览器断连/退出撤销。桌面关闭主动断开 HTTP 会话并摘除 socket。进程被强杀留下旧文件时，确认没有运行中的该实例后手动清理残留 **`webui.sock`** 再开启；应用不会猜测并删除旧路径。

## 反代约束示例（Nginx，需替换路径/域名并实际验权）

下例只描述预期配置，并未部署或验证实际 Nginx。拒绝未知 SNI/Host 的默认站点、访问控制、防火墙和证书续期由实际部署负责。不要为此站增加 HTTP 反代；必要时只做静态重定向，不收认证信息。建议首先限本人设备或私有网络，不对公网默认开放。

```nginx
upstream swarmbot_webui {
    server unix:/absolute/swarmbot-data/webui.sock;
}
server {
    listen 443 ssl;
    server_name swarm.example.test;
    ssl_certificate     /path/to/cert.pem;
    ssl_certificate_key /path/to/key.pem;
    if ($http_host != "swarm.example.test") { return 421; }
    add_header Strict-Transport-Security "max-age=31536000" always;
    access_log off;
    client_max_body_size 64k;
    location / {
        proxy_pass http://swarmbot_webui;
        proxy_http_version 1.1;
        proxy_set_header Connection close;
        proxy_set_header Host swarm.example.test;
        proxy_set_header Origin $http_origin;
        proxy_set_header X-Swarm-Proxy-Proto https;
        # 由反代的受保护配置提供下一行，不得提交真实密钥或使用 $http_x_swarm_proxy_key：
        include /path/to/private/swarmbot-proxy-key.conf;
        proxy_set_header Authorization "";
        proxy_set_header Forwarded "";
        proxy_set_header X-Forwarded-For "";
        proxy_set_header X-Forwarded-Host "";
        proxy_set_header X-Forwarded-Proto "";
        proxy_set_header X-Forwarded-Port "";
        proxy_request_buffering on;
        proxy_next_upstream off;
        proxy_cache off;
    }
}
```

受保护 include 内只写 `proxy_set_header X-Swarm-Proxy-Key "<同一 64 位小写十六进制字符串>";`。不要在反代日志启用调试或写请求体、Cookie、代理头；不要使 TLS 入口将请求重试给另一个后端。WebUI HTTP 层固定 Host、严格检查 POST Origin、拒绝重复头、流式/升级请求和不在清单的 API；同源浏览器 API 需要 `X-Swarm-UI: 1`，不提供 CORS。使用标准 HTTP/1.1，连接一次一请求。

## 能力与边界

- 从已存在的群组读取群聊、历史分页及单条正文；拓扑显示群阵容和所选轮次的派发、运行状态，不导出进程、路径、日志或执行凭据。正文是群聊内容，认证所有者可以看到，不等于服务存储了代理秘密。页面只用安全文本 DOM，无原始 HTML 渲染。
- 发消息只接受文本与客户端生成的编号，状态以持久回执为准；同键同内容读回原回执，同键异内容拒绝。断线恢复只读：分页补齐已读上界与最新窗口之间的消息，同时按序号读回已显示的旧进度卡；失败后从已收取的一页继续，切群不会让迟到响应覆盖当前群。同一页的手动重试沿用原编号，不在浏览器存储正文或凭据。刷新页面后先核对持久历史，不盲发。停止绑定群和所选轮次，与桌面共用停止规则。
- 在线页约 4 秒读快照，后台页不轮询；限制 Web 连接/消息尺寸及登录、读、发、停预算。客户端收到 `429` 后退避；桌面停止不受 Web 限流控制。当前不启用 SSE 或跨端实时推送。
- 浏览器没有主机目录选择、Bot 管理、任意本机命令/UDS、附件、多模型、热替换或补丁应用端点。是否能真正执行任务仍由现有守护进程运行边界决定；本切片不放行真实 CLI/付费模型。与桌面共用所有者 ID，认证来源由守护进程从内部连接推导；Web 受理和停止的业务审计留在 SQLite，网关自身记录必要脱敏事件到 `0600 webui-audit.jsonl`，不写请求内容、路径、登录码、会话、代理密钥。审计不可写则拒绝新发送/登录，不拦撤权或停止。频繁拒绝按分钟限制落盘，管理员按自身保留期在 WebUI 关闭后管理审计文件。

### 上线前单独验收

在授权的 HTTPS 测试入口用浏览器和反代共同验证：错误 Host/Origin/证书、外部伪造代理头、未登录、重放登录码和已退出 Cookie 均拒绝；受权用户发送一次后断网，恢复只读回，桌面刷新看到同一轮次；再试选中停止和桌面关闭。没有这一步，不据 UDS 单测声称真实跨设备入口已验证。
