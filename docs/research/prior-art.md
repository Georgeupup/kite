# Kite 前期调研：同类项目、Claude Code 无头协议、iPhone PWA 约束

> 调研日期：2026-12-10。star 数、最近推送时间取自当天的 GitHub REST API（`api.github.com/repos/<owner>/<repo>`）。
> 每条结论后附来源；"本机实测"指在调研机器上用 Claude Code 2.1.322 观察到的现象。
> 参考实现 looklook（AGPL）只描述其行为，不引用代码。

---

## 0. 结论速览

1. **官方已有同类功能**：Claude Code 自带 Remote Control（`claude remote-control` / `--rc`），可以从 claude.ai 或 Claude App 接管本地会话。它只发出站 HTTPS，消息经 Anthropic API 中转，有移动推送。它**只支持订阅登录，不支持 API key**，并且非 server 模式下"一个进程一个远程会话"。Kite 的差异点要放在自托管、多会话和 PWA 上。[remote-control](https://code.claude.com/docs/en/remote-control)
2. **驱动方式之争已经有结果**：要做结构化审批，用 `claude -p` stream-json 加 control 协议（或封装它的 Agent SDK），而不是终端抓屏。CloudCLI、Happy remote 模式和 looklook 都走这条路；Ovis、AoE、Collie 用 tmux 或终端，审批要靠 hook 加屏幕状态，脆弱且要按 CC 版本适配。
3. **审批的关键**：`--permission-prompt-tool stdio` 让 CLI 通过 stdout 发 `control_request{subtype:"can_use_tool"}`，回调**可以无限期挂起**，正好适合"手机上慢慢点"。[user-input](https://code.claude.com/docs/en/agent-sdk/user-input)
4. **E2E 最好的样板是 Ovis**：Noise NK 握手，PC 公钥通过 QR 码传给手机，中转看不到内容，还有防降级检查。Happy 用 NaCl/AES-GCM 做应用层加密。CodeRail 明确写了"不是 E2E"。
5. **用量和上下文都有文档化的拿法**：stream-json 里把 `/usage` 当作 prompt 发出去，会得到 `usage_report.rate_limits.limits[]`（5 小时、每周、按模型的周额度，含重置时间）；`get_context_usage` control 请求或 `/context` 能拿到 `/context` 的全部分项。statusline 只在交互模式下有。见 2.8。
6. **iOS PWA 的硬约束**：Web Push 要求 iOS 16.4+、加到主屏幕、用户手势里订阅、每条推送都必须显示（否则权限被撤销）、payload ≤ 4 KB。后台 WebSocket 不可靠，回到前台要重连。

---

## 1. 开源项目：从手机或浏览器远程驱动 Claude Code

### 1.1 siteboon/claudecodeui（CloudCLI，原名 Claude Code UI）

| 项 | 内容 |
|---|---|
| 仓库 / 许可 | https://github.com/siteboon/claudecodeui ，AGPL-3.0 |
| 活跃度 | 约 15.0k star，2026-12-10 仍有推送 |
| 技术栈 | Node（≥22）+ TypeScript；依赖 `@anthropic-ai/claude-agent-sdk`、`node-pty`、`better-sqlite3`、`bcrypt`、`jsonwebtoken`、`web-push`（[package.json](https://github.com/siteboon/claudecodeui/blob/main/package.json)） |
| 驱动方式 | **Agent SDK `query()`**，在 `canUseTool` 回调里处理审批（[claude-runtime.provider.ts](https://github.com/siteboon/claudecodeui/blob/main/server/modules/providers/list/claude/claude-runtime.provider.ts)）。历史会话直接读 `~/.claude/projects/**.jsonl`，连 subagent 的 `subagents/agent-<id>.jsonl` 也读（[claude-sessions.provider.ts](https://github.com/siteboon/claudecodeui/blob/main/server/modules/providers/list/claude/claude-sessions.provider.ts)）。另外用 node-pty 提供 Shell 标签页 |
| 审批到手机 | 回调里通过 WebSocket 发 `permission_request`。用户答复或取消后，向**所有已连接的标签页**广播 `permission_resolved` / `permission_cancelled`，避免别的标签页还留着旧卡片；同一个请求同时触发一条带 dedupeKey 的通知（同上文件） |
| 远程访问 | 自托管时是"浏览器访问 `[yourip]:port`"，即局域网；托管版 CloudCLI Cloud 收费（[README](https://github.com/siteboon/claudecodeui#readme)） |
| 认证 | 用户名加密码（bcrypt），签发 JWT；WebSocket 握手从 URL query 的 `token` 取 JWT，日志里会把它打码（[auth.service.ts](https://github.com/siteboon/claudecodeui/blob/main/server/modules/auth/auth.service.ts)、[websocket-auth.service.ts](https://github.com/siteboon/claudecodeui/blob/main/server/modules/websocket/services/websocket-auth.service.ts)） |
| E2E | 无（自托管时直连，可信边界就是你自己的网络） |
| 值得借鉴 | 默认关闭所有工具，在设置里逐个打开；自动发现 `~/.claude` 下的全部会话；README 里 "vs Remote Control" 一节讲清了差异化（多会话、配置与 CLI 共享）（[README](https://github.com/siteboon/claudecodeui#readme)） |
| 坑 | 讨论最多的 issue/PR 集中在多 provider（Antigravity、Codex app-server 等）和会话架构重构（[issues 按评论排序](https://github.com/siteboon/claudecodeui/issues?q=sort%3Acomments-desc)），说明"同时支持很多 CLI"维护成本很高 |

### 1.2 slopus/happy（Happy）

| 项 | 内容 |
|---|---|
| 仓库 / 许可 | https://github.com/slopus/happy ，MIT |
| 活跃度 | 约 25.0k star，2026-12-10 有推送；有 App Store 和 Google Play 原生 App（[README](https://github.com/slopus/happy#readme)） |
| 技术栈 | monorepo：原生 iOS（Swift/UIKit）、Android（Kotlin）、`happy-cli`（TS）、`happy-server`（TS；生产 Docker 镜像用 Rust 移植版 `happy-server-rs`，Postgres，单副本）、推送用 Cloudflare Worker 走 APNs/FCM（[README](https://github.com/slopus/happy#readme)、[deployment.md](https://github.com/slopus/happy/blob/main/docs/deployment.md)） |
| 驱动方式 | **两种模式**。local 模式在终端里起交互式 `claude`，通过 `--settings` 注入 SessionStart hook 拿到 session id，再扫描 JSONL transcript 同步给手机（[claudeLocal.ts](https://github.com/slopus/happy/blob/main/packages/happy-cli/src/claude/claudeLocal.ts)、[sessionScanner.ts](https://github.com/slopus/happy/blob/main/packages/happy-cli/src/claude/utils/sessionScanner.ts)）。remote 模式封装官方 Agent SDK `query()`，用 `canCallTool` 回调审批（[sdk/query.ts](https://github.com/slopus/happy/blob/main/packages/happy-cli/src/claude/sdk/query.ts)、[claudeRemote.ts](https://github.com/slopus/happy/blob/main/packages/happy-cli/src/claude/claudeRemote.ts)） |
| 审批到手机 | remote 模式的 `canCallTool` 把请求经加密通道发给 App。权限模式由 App 随每条消息的 `meta.permissionMode` 下发，CLI 端映射成 SDK 模式（如 `yolo→bypassPermissions`）（[permission-resolution.md](https://github.com/slopus/happy/blob/main/docs/permission-resolution.md)） |
| 远程访问 | CLI daemon 和 App 都连到中转服务器（HTTP + Socket.IO）；默认用官方托管服务器，可用 `HAPPY_SERVER_URL` 指向自建（[cli-architecture.md](https://github.com/slopus/happy/blob/main/docs/cli-architecture.md)） |
| 认证 | 公钥身份：`POST /v1/auth` 提交 `{publicKey, challenge, signature}` 换 Bearer token；终端配对走 `/v1/auth/request` 和 `/v1/auth/response`，由已登录设备批准（[api.md](https://github.com/slopus/happy/blob/main/docs/api.md)） |
| E2E | 有。旧方案用 NaCl secretbox（XSalsa20-Poly1305，32 字节共享密钥）；新方案每个会话或机器一个 AES-256-GCM dataKey，用 `tweetnacl.box` 加临时密钥对封装。服务端只能看到元数据，少数服务端令牌用服务端 KeyTree 加密，不属于 E2E（[encryption.md](https://github.com/slopus/happy/blob/main/docs/encryption.md)） |
| 值得借鉴 | 本地终端和手机可以无缝切换；"多人进同一会话"；推送服务独立部署 |
| 坑 | ① **托管中转是单点**：#1866 "Hosted server … returns 404 on all paths"，期间手机和 daemon 全部断开，#323、#319 也是同类问题（[#1866](https://github.com/slopus/happy/issues/1866)、[#323](https://github.com/slopus/happy/issues/323)）；② 跟进 CC 大版本有滞后（[#149 Allow use of Claude Code v2.0.0](https://github.com/slopus/happy/issues/149)）；③ 用户要求"纯局域网、不要中转"（[#101](https://github.com/slopus/happy/issues/101)），理由是"essentially a remote backdoor into my dev machine"；④ Codex 等其他 agent 的审批卡死（[#302](https://github.com/slopus/happy/issues/302)） |

### 1.3 sugyan/claude-code-webui

| 项 | 内容 |
|---|---|
| 仓库 / 许可 | https://github.com/sugyan/claude-code-webui ，MIT；**已归档、不再维护**（[README](https://github.com/sugyan/claude-code-webui#readme)） |
| 活跃度 | 约 1.1k star，最后推送 2026-05 |
| 技术栈 | Deno/Node + Hono 后端，React 前端；锁定旧包 `@anthropic-ai/claude-code@1.0.108` 的 `query()`（[backend/handlers/chat.ts](https://github.com/sugyan/claude-code-webui/blob/main/backend/handlers/chat.ts)、[backend/package.json](https://github.com/sugyan/claude-code-webui/blob/main/backend/package.json)） |
| 驱动 / 审批 | SDK `query()` 单轮调用，中止靠 AbortController。审批是**先被拒绝、再重试**：前端发现工具因权限出错后弹窗，用户允许后带上 `allowedTools` 重发请求；ExitPlanMode 走单独的计划确认界面（[ChatPage.tsx](https://github.com/sugyan/claude-code-webui/blob/main/frontend/src/components/ChatPage.tsx)） |
| 远程 / 认证 / E2E | 只考虑局域网，"No authentication: Currently no built-in auth mechanism"（[README](https://github.com/sugyan/claude-code-webui#readme)） |
| 教训 | "拒绝后重试"会让 Claude 先看到一次失败再换路径，浪费回合，体验也不连贯，应该用 `canUseTool` 挂起 |

### 1.4 ovis-sh/ovis（Ovis）

| 项 | 内容 |
|---|---|
| 仓库 / 许可 | https://github.com/ovis-sh/ovis ，MIT；约 2.4k star，2026-09 创建，很活跃 |
| 技术栈 | TS / Bun / React，终端基于 herdr 和 libghostty；中转跑在 Cloudflare 上，也可以用 Bun 自建（[README](https://github.com/ovis-sh/ovis#readme)、[docs/relay.md](https://github.com/ovis-sh/ovis/blob/main/docs/relay.md)） |
| 驱动方式 | **真终端里的交互式 TUI** + 通过 `--settings` 注入的 hooks（PermissionRequest、UserPromptSubmit、Stop 等）+ 读 transcript + 识别屏幕上的对话框。源码注释写了按 CC 2.1.330 实测的行为：hook 等待时终端里也画着对话框，**先回答的一方生效**；在终端里答了以后，hook 再答会被忽略（[apps/host/approvals/claude.ts](https://github.com/ovis-sh/ovis/blob/main/apps/host/approvals/claude.ts)） |
| 审批到手机 | 审批和 AskUserQuestion 以卡片形式出现，AskUserQuestion 用 PermissionRequest hook 的 allow 加 `answers` 回答（同上）；App 关闭时也能收到推送（[README](https://github.com/ovis-sh/ovis#readme)） |
| 远程访问 | Ovis relay（PC 和手机都向外连接）、Tailscale 或 SSH 三选一（[README](https://github.com/ovis-sh/ovis#readme)） |
| 认证 / E2E | **业内最严谨**：Noise NK（`Noise_NK_25519_ChaChaPoly_SHA256`），可选混合 ML-KEM-768 套件。手机通过 QR 码预先拿到 PC 公钥，所以只有真正的 PC 能完成握手；PC 在加密通道里回传 hello 的 SHA-256，用来防止中转剥离强套件；重放、乱序或伪造的记录会直接断开连接；手机凭配对码或自己的密钥签名入场，配对码有失败次数限制（[docs/relay.md#trust-model](https://github.com/ovis-sh/ovis/blob/main/docs/relay.md#trust-model)） |
| 值得借鉴 | 信任模型文档写明了**中转能看到什么**（连接时间、帧大小、按键节奏），没有夸大 E2E；也指出 Web 客户端从 `app.ovis.sh` 加载（同上） |
| 坑 | 终端或屏幕驱动必须按 CC 版本维护 fixture（仓库里有 `claude-bash-requires-approval-2.1.330-*.txt` 这类屏幕快照，见 [apps/host/fixtures](https://github.com/ovis-sh/ovis/tree/main/apps/host/fixtures)） |

### 1.5 agent-of-empires/agent-of-empires（AoE）

| 项 | 内容 |
|---|---|
| 仓库 / 许可 | https://github.com/agent-of-empires/agent-of-empires ，MIT；约 5.5k star，**Rust** |
| 驱动方式 | 每个 agent 是一个普通 tmux 会话，AoE 在外面加状态检测、worktree 和沙箱；状态靠各 agent 的 hooks 写状态文件（[README FAQ](https://github.com/agent-of-empires/agent-of-empires#faq)、`src/hooks/`） |
| 审批 | 在网页终端（xterm）里直接按键，没有结构化卡片（[docs/guides/web-dashboard.md](https://github.com/agent-of-empires/agent-of-empires/blob/main/docs/guides/web-dashboard.md)） |
| 远程访问 | `aoe serve --remote` 依次尝试 Tailscale Funnel、具名 Cloudflare tunnel、Cloudflare quick tunnel；`--tailnet` 只在 tailnet 内可达；绑定 `0.0.0.0` 时，明文 HTTP 的远端请求返回 426（同上） |
| 认证 | 默认用 URL token（首次访问后变成 cookie），remote/tailnet 模式下 **token 每 4 小时轮换**；可加 passphrase 登录墙；remote 模式会打印手机配对二维码（同上） |
| 推送 | 标准 VAPID Web Push；用户正在看 dashboard 时改成页面内 toast。文档特别指出 Safari 和 iPhone 上一律发系统通知，"because WebKit revokes a subscription whose pushes show nothing"；推送订阅和 bearer token 绑定（[docs/push-notifications.md](https://github.com/agent-of-empires/agent-of-empires/blob/main/docs/push-notifications.md)） |

### 1.6 AltanS/collie（ColliePWA）

| 项 | 内容 |
|---|---|
| 仓库 / 许可 | https://github.com/AltanS/collie ，MIT；约 1.8k star；**纯 PWA，不上架应用商店** |
| 驱动 / 远程 | 显示 herdr、tmux、zellij 里的终端 agent；只通过 Tailscale（`tailscale serve`）访问，README 强调 "Never `tailscale funnel` this"（[README](https://github.com/AltanS/collie#readme)） |
| 认证 | `collie qr` 扫码配对。README 指出 **iOS 上主屏幕 App 和 Safari 的存储是分开的**，所以必须在主屏幕 App 里配对（同上） |
| 推送经验 | 用 `collie push-keys` 生成 VAPID 密钥（文件权限 600）；Web Push 需要 HTTPS（由 tailscale serve 提供证书）；在锁屏上撤掉一条提醒要消耗一次"什么都不显示的推送"，所以每台手机每天最多发 4 次；角标需要 iOS 16.4+、已加到主屏幕、已授权通知（[docs/voice-and-push.md](https://github.com/AltanS/collie/blob/main/docs/voice-and-push.md)） |

### 1.7 其他值得一看的

| 项目 | 要点 |
|---|---|
| [wiva-hq/CodeRail](https://github.com/wiva-hq/CodeRail)（Apache-2.0，约 100 star） | 自托管，Bun + SQLite 单容器；每台电脑跑一个 bridge，**只发出站连接**，通过 ACP 适配器驱动 claude/codex；审批可以在浏览器或推送里完成；README 明说 "**Not end-to-end encrypted: your server keeps the history**"（[README](https://github.com/wiva-hq/CodeRail#readme)） |
| [yuuichieguchi/claude-remote-approver](https://github.com/yuuichieguchi/claude-remote-approver)（MIT） | 最小方案：**PermissionRequest hook** 把请求发到 ntfy topic，再用 SSE 订阅 `<topic>-response` 等待答复；按钮有 Approve / Always Approve（仅当带 `permission_suggestions` 时出现）/ Deny；**超时返回 `{"behavior":"ask"}`，回落到终端提示**；AskUserQuestion 每条通知最多 3 个选项，多出来就拆成几条（[README](https://github.com/yuuichieguchi/claude-remote-approver#readme)） |
| [happier-dev/happier](https://github.com/happier-dev/happier)（MIT，约 2.7k star） | 和 Happy 同一类形态，自称 "Self-hostable · End-to-end encrypted"，一条命令 `happier relay host install` 就能自建中转；中转能看到会话 id、时间戳、回合状态和用量元数据（[README](https://github.com/happier-dev/happier#readme)） |
| **官方 Remote Control** | 只发出站 HTTPS、不开放入站端口，所有流量经 Anthropic API（TLS），使用多种短期、单一用途的凭证；推送有 "Push when actions required" 开关；用户在终端打字时不推送，`CLAUDE_CLIENT_PRESENCE_FILE` 可以表示"我在电脑前"；可选 Trusted Devices（设备验证加近期认证）（[remote-control](https://code.claude.com/docs/en/remote-control)） |

### 1.8 对比表

| 项目 | 许可 | star | 栈 | 驱动 claude | 审批到手机 | 远程方式 | 认证 | E2E |
|---|---|---|---|---|---|---|---|---|
| CloudCLI | AGPL-3.0 | 15.0k | Node/TS | Agent SDK + 读 JSONL | canUseTool → WS 卡片，多标签页同步 | LAN / 托管云 | 密码 + JWT | 否 |
| Happy | MIT | 25.0k | Swift/Kotlin/TS/Rust | 交互 TUI + hook + JSONL；remote 模式用 Agent SDK | canCallTool → 加密通道 | 托管或自建中转 | 公钥签名 + 设备批准 | 是（NaCl/AES-GCM） |
| claude-code-webui | MIT（归档） | 1.1k | Deno/React | 旧版 SDK query | 先拒绝再重试 | LAN | 无 | 否 |
| Ovis | MIT | 2.4k | Bun/TS | 真终端 TUI + hooks + 屏幕识别 | PermissionRequest hook → 卡片 | 自有中转 / Tailscale / SSH | QR 配对 + 设备密钥 | 是（Noise NK + PQ） |
| AoE | MIT | 5.5k | Rust | tmux + hooks 状态 | 网页终端按键 | Funnel / CF tunnel / tailnet | URL token（4h 轮换）+ passphrase | 否（TLS） |
| Collie | MIT | 1.8k | TS PWA | tmux/herdr 终端 | 终端交互 + 推送 | 仅 Tailscale | QR 配对 | 否（tailnet 加密） |
| CodeRail | Apache-2.0 | 0.1k | Bun/SQLite | ACP 适配器 | 浏览器或推送 | 自托管服务器，出站 bridge | 邀请制账号 | 否（明确说明） |
| remote-approver | MIT | <0.1k | Node | PermissionRequest hook | ntfy 推送按钮 | ntfy.sh | topic 名 | 否 |
| 官方 Remote Control | 闭源 | — | — | CLI 内置 | 官方 App 推送 | Anthropic 中转 | claude.ai 账号（可选 Trusted Devices） | 否（TLS） |

### 1.9 Kite 应借鉴 / 应避免

**借鉴**
- 用 stream-json + control 协议驱动，通过 `can_use_tool` 挂起等手机回答（第 2 节）。不抓屏，也不靠"拒绝后重试"。
- agent 和手机都只向中转发起**出站**连接（Remote Control、CodeRail、Ovis、Happy 都是这样），开发机不开放入站端口。
- 学 Ovis 做应用层 E2E：手机通过 QR 码拿到 agent 公钥，用 Noise NK 握手，中转只转发密文。同时**照实写清**：PWA 的 JS 由中转提供，中转被攻破时可以下发恶意前端；Ovis 的信任模型同样说明了客户端从哪里加载（[relay.md](https://github.com/ovis-sh/ovis/blob/main/docs/relay.md)）。
- 审批卡提供 "允许一次 / 本会话总是允许 / 拒绝并附理由"，"总是允许"用 CLI 给的 `permission_suggestions`（[user-input](https://code.claude.com/docs/en/agent-sdk/user-input)、remote-approver）。
- 审批答复后**向所有客户端广播 resolved**，客户端重连后重发仍在等待的请求（CloudCLI 的做法）。
- 用户正在看页面时不发推送、改成页面内提示（AoE、Remote Control），但 iOS 上每条推送仍必须真的显示出来（第 3 节）。
- 空闲时结束 claude 进程，下次用 `--resume` 接上（looklook 的做法，见 2.6）。

**避免**
- 依赖第三方托管中转（Happy #1866 那样一宕机全断）。Kite 用自己的 VPS，但要做健康检查和告警。
- 把长期 token 放在 URL query 里（CloudCLI 的 WS、AoE 的首个 URL）：容易进日志和历史记录。改用 HttpOnly cookie + passkey。
- 同一个 session 同时被两个进程 `--resume`：官方文档说两个进程会写同一个 transcript，之后可能丢消息（[sessions](https://code.claude.com/docs/en/sessions#branch-a-session)）。
- 把 JSONL 格式当成稳定 API（第 2.5 节）。
- 无认证的局域网模式（sugyan）。

---

## 2. Claude Code 无头 / stream-json 协议

### 2.1 启动参数

| 参数 | 官方说明（摘要） | 来源 |
|---|---|---|
| `-p` / `--print` | 非交互运行；失败时把结果打到 stdout | [headless](https://code.claude.com/docs/en/headless) |
| `--input-format stream-json` | print 模式的输入格式，可选 `text` / `stream-json` | [cli-reference](https://code.claude.com/docs/en/cli-reference) |
| `--output-format stream-json` | 换行分隔的 JSON 事件流 | 同上 |
| `--verbose` | 输出完整的逐回合内容；stream-json 输出必须带上（SDK 启动时总是加这个参数） | 同上；[subprocess_cli.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/transport/subprocess_cli.py) |
| `--include-partial-messages` | 输出 `stream_event` 增量；需要 `--print` 和 stream-json | [cli-reference](https://code.claude.com/docs/en/cli-reference) |
| `--permission-prompt-tool` | 官方文档只写了传 MCP 工具名（`mcp__server__tool`）。**`stdio` 这个值文档里没有**，它是 SDK 内部用的：只要设置了 `can_use_tool`，SDK 就自动把它设成 `"stdio"`，让 CLI "sends permission requests over the control protocol" | [cli-reference](https://code.claude.com/docs/en/cli-reference)；[types.py `_configure_can_use_tool`](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/types.py) |
| `--permission-prompts host\|none` | 默认 `host`，权限请求发给 SDK 宿主或 prompt tool；`none` 表示直接拒绝（v2.1.259+） | [cli-reference](https://code.claude.com/docs/en/cli-reference) |
| `--resume <id\|jsonl 路径>` | 按 ID 先在当前项目查找，找不到再查本机所有项目；也可以直接传 `.jsonl` 的绝对路径 | 同上 |
| `--fork-session` / `--resume-session-at` | 恢复时生成新 ID；后者由 SDK 的 `resume_session_at` 选项传入 | 同上；[subprocess_cli.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/transport/subprocess_cli.py) |
| `--replay-user-messages` | 把 stdin 收到的 user 消息回显到 stdout 作为确认 | [cli-reference](https://code.claude.com/docs/en/cli-reference) |
| `--permission-mode` | `default`(=manual) / `acceptEdits` / `plan` / `auto` / `dontAsk` / `bypassPermissions` | 同上 |

需要注意的行为：
- **v2.1.302 起，`-p` 在没有指定模式时以 Manual 模式启动**，需要审批的调用如果没人批准就会被拒绝，所以 Kite 必须接上 prompt tool 或 SDK 宿主（[headless](https://code.claude.com/docs/en/headless#auto-approve-tools)）。
- 不加 `--bare` 时，`-p` 会运行项目 `.claude/settings.json` 里的 hooks，连接 `.mcp.json` 里的 MCP，**不弹信任对话框**（[headless](https://code.claude.com/docs/en/headless#start-faster-with-bare-mode)）。`--bare` 不使用订阅登录，只认 `ANTHROPIC_API_KEY`（同上）。
- 用 SIGTERM 结束时退出码 143，当前回合不会被记录；要正常结束回合，先发 `interrupt` 或 SIGINT（[headless](https://code.claude.com/docs/en/headless#stop-a-run-with-sigterm)）。
- `-p` 和 SDK 创建的会话**不出现在 picker 和 `--continue` 里**，但可以用 ID `--resume`；`-p` 运行**不会自动生成标题**（[sessions](https://code.claude.com/docs/en/sessions)）。

### 2.2 输出消息类型（stdout，每行一个 JSON）

| `type` / `subtype` | 说明 | 来源 |
|---|---|---|
| `system/init` | 第一条（前面可能有 hook 或插件安装事件）。含 model、tools、mcp_servers、plugins，以及 `capabilities` 数组（例如 `interrupt_receipt_v1`、`interrupt_cancel_queued_v1`），**判断功能用 capabilities，不要比较版本号** | [headless](https://code.claude.com/docs/en/headless#read-session-metadata) |
| `assistant` / `user` | 完整消息；`parent_tool_use_id` 为 null 表示主线，非 null 表示 subagent | [headless](https://code.claude.com/docs/en/headless#follow-subagent-messages) |
| `stream_event` | 原始 API 流事件，例如 `content_block_delta` 里的 `text_delta` | [headless](https://code.claude.com/docs/en/headless#stream-responses) |
| `result` | 每回合结束时一条，含成本和 session 元数据。**result 之后还可能有新回合**（任务通知），所以要按 type 识别，不能当作流结束 | 同上 |
| `system/api_retry` | 重试事件，带 `attempt`、`retry_delay_ms`、`error`（如 `rate_limit`、`billing_error`） | [headless](https://code.claude.com/docs/en/headless#handle-api-retries) |
| `system/permission_denied` | 在 `--permission-prompts none` 下被拒绝的调用 | [headless](https://code.claude.com/docs/en/headless#turn-off-permission-prompts-in-unattended-runs) |
| `system/task_*`、`rate_limit_event`、`conversation_reset`、`prompt_suggestion`、hook 事件 | SDK 解析器能识别的其他类型；**不认识的类型直接跳过**，以兼容新版本 | [message_parser.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/message_parser.py)；[cli-reference `--prompt-suggestions`](https://code.claude.com/docs/en/cli-reference) |

输入（stdin）的 user 消息格式：`{"type":"user","message":{"role":"user","content":…},"parent_tool_use_id":null,"session_id":…}`（[client.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/client.py)）。

### 2.3 control_request / control_response

信封格式（来源：[types.py "SDK Control Protocol"](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/types.py)、[query.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/query.py)）：
- 请求：`{"type":"control_request","request_id":"…","request":{"subtype":…, …}}`，**双方都可以发起**。
- 答复：`{"type":"control_response","response":{"subtype":"success","request_id","response":{…}}}`，出错时 subtype 为 `"error"`，带 `error` 字符串。

| 方向 | subtype | 字段 / 语义 |
|---|---|---|
| 宿主 → CLI | `initialize` | `hooks`（按事件名注册 `hookCallbackIds`）、`agents`、`skills`、`forwardSubagentText` 等；SDK 给它的超时更长，因为要等 MCP 启动 |
| 宿主 → CLI | `interrupt` | 停止当前回合 |
| 宿主 → CLI | `set_permission_mode` | `{mode}` |
| 宿主 → CLI | `set_model` | `{model}`，null 表示恢复默认 |
| 宿主 → CLI | `rewind_files` / `mcp_reconnect` / `mcp_toggle` / `stop_task` / `mcp_status` / `get_context_usage` | 见 SDK 源码 |
| CLI → 宿主 | `can_use_tool` | `tool_name`、`input`、`permission_suggestions`、`blocked_path`、`decision_reason`、`title`、`display_name`、`description`、`tool_use_id`、`agent_id` |
| CLI → 宿主 | `hook_callback` | `callback_id`、`input`、`tool_use_id` |
| CLI → 宿主 | `mcp_message` | 进程内 SDK MCP server 的消息 |

`can_use_tool` 的答复：
- 允许：`{"behavior":"allow","updatedInput":{…},"updatedPermissions":[…]?}`。v2.1.207 之前不带 `updatedInput` 会被当成拒绝（[user-input](https://code.claude.com/docs/en/agent-sdk/user-input#respond-to-tool-requests)）。
- 拒绝：`{"behavior":"deny","message":"…","interrupt":bool?}`。message 不能为空，SDK 会补一个默认值（[query.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/query.py)）。
- **回调可以无限期挂起**："The callback can stay pending indefinitely"。如果要让进程先退出、之后再接上，就在 PreToolUse hook 里返回 `defer`（[user-input](https://code.claude.com/docs/en/agent-sdk/user-input)）。
- 权限规则、权限模式和 allow 规则会先于回调生效，所以有些调用根本不会到达回调（同上）。

TS SDK 的 Query 对象还提供 `applyFlagSettings`、`supportedModels`、`stopTask`、`backgroundTasks` 等方法（[TS 参考](https://code.claude.com/docs/en/agent-sdk/typescript)），它们最终都是 control 请求。

### 2.4 AskUserQuestion 与计划模式

- **AskUserQuestion** 也走 `can_use_tool`，`tool_name=="AskUserQuestion"`。input 是 `questions[]`，每个问题有 `question`、`header`（≤12 字符）、`options`（2–4 个，含 `label` 和 `description`）、`multiSelect`；**每次调用 1–4 个问题**；subagent 里不能用。答复用 allow，`updatedInput` 里原样带回 `questions`，再加 `answers: {问题原文: 选中的 label}`（多选时用数组或 `", "` 连接；"Other" 填用户自己输入的文字）。可选的 `response` 字段表示用户没有逐题回答、直接打了一段回复（[user-input](https://code.claude.com/docs/en/agent-sdk/user-input#handle-clarifying-questions)）。
- 在 `--permission-prompts none` 下 AskUserQuestion 会被移除（[headless](https://code.claude.com/docs/en/headless#turn-off-permission-prompts-in-unattended-runs)）。连着 Remote Control 时问题会一直等用户回答（[tools-reference](https://code.claude.com/docs/en/tools-reference#askuserquestion-tool-behavior)）。
- **计划审批**：`ExitPlanMode` 是一个需要权限的工具（"Presents a plan for approval and exits plan mode"，[tools-reference](https://code.claude.com/docs/en/tools-reference)），所以同样以 `can_use_tool` 的形式到达宿主。批准用 allow（可以在 `updatedPermissions` 里加 `setMode` 切到 acceptEdits 等模式），要求修改就用 deny 并附上反馈。looklook 就是这样把"批准并自动接受改动 / 批准但逐个确认 / 不批准并给反馈"三个选项映射成这两种答复的（见 2.6）。
- `claude -p --resume` 要恢复到 plan 模式，条件之一是传了 `--permission-prompt-tool` 且没有用 `none`（[sessions](https://code.claude.com/docs/en/sessions#resume-in-plan-mode-with--p)）。

### 2.5 Transcript 存储

- 路径：`~/.claude/projects/<project>/<session-id>.jsonl`，其中 `<project>` 是工作目录路径里非字母数字字符换成 `-`，超过 200 字符时截断并加 hash；`CLAUDE_CONFIG_DIR` 可以改根目录；默认保留 30 天（`cleanupPeriodDays`）（[sessions](https://code.claude.com/docs/en/sessions#where-transcripts-are-stored)）。
- 格式："The entry format is **internal** to Claude Code and changes between versions"，官方建议用 `/export` 或脚本接口（同上）。
- 本机实测（CC 2.1.322）：一行一个对象，`type` 有 `user`、`assistant`、`system`、`attachment`、`ai-title`、`last-prompt`、`queue-operation`、`api-request*`、`mode`、`cost-state` 等；消息记录带 `uuid`、`parentUuid`、`sessionId`、`isSidechain`、`cwd`、`gitBranch`、`version`、`permissionMode`、`toolUseResult` 等字段。subagent 写在 `<session>/subagents/agent-<id>.jsonl`（CloudCLI 也这样读，见 [claude-sessions.provider.ts](https://github.com/siteboon/claudecodeui/blob/main/server/modules/providers/list/claude/claude-sessions.provider.ts)）。
- hooks 的输入里带 `transcript_path`，可以用来定位文件（[sessions](https://code.claude.com/docs/en/sessions#access-conversations-from-scripts)）。
- **对 Kite 的含义**：实时内容以 stream-json 为准；JSONL 只用来回放历史，并且要做容错解析。

### 2.6 参考实现：looklook 的做法（只描述行为）

来源：`/workspace/looklook-oss/client/src/chat/claude_sdk.rs`、`claude_chat.rs`、`agent.rs`、`/workspace/looklook-oss/client/src/gateway/{mod,access,remote}.rs`。

- **进程模型**：每个对话一个 `claude` 子进程，用 `-p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio` 启动，另加 `--resume`（必要时加 `--fork-session` / `--resume-session-at`）、`--model`、`--permission-mode`、`--add-dir`（附件目录）和 `--settings`。客户端退出时 stdin 关闭，子进程随之退出；空闲、没人看、也没有后台任务时会被回收，下次发消息时再 `--resume`。
- **请求和答复配对**：按自增 `request_id` 匹配，控制请求超时 60 秒（`initialize` 要加载插件和 MCP，所以慢）；进程退出时保留最后 40 行 stderr，在界面上显示。
- **hooks 走 stdio**：在 `initialize` 里注册 SessionStart、PreToolUse、Stop 等事件的 `hookCallbackIds`，失败策略设为 `onFailure: continue`，宿主出问题时不会卡住 claude。
- **审批**：收到 `can_use_tool` 后**挂起、没有超时**。没人回答时（进程停止或退出）答复 deny 并附上说明；allow 时补上原 input。"本会话总是允许"生成 `addRules`（Bash 时带上命令作为 ruleContent），目的地是 session；"允许访问目录"只回传建议里的 `addDirectories`，故意丢掉可能附带的 `setMode`。还处理 MCP 的 `elicitation` 控制请求。
- **能力检测**：从 `system/init` 的 `capabilities` 判断是否支持 `interrupt_send_now_v1`，据此决定"立即发送"怎么实现。
- **实测的坑**：`-p` 不会写 `ai-title`，需要自己生成标题；编辑重发后，下次 `--resume` 会回到 `last-prompt.leafUuid` 指向的旧分支，必须先改正它；Windows 上 npm 装的是 `claude.cmd`，要经 `cmd /C` 调用；以 root 运行时要设 `IS_SANDBOX=1`。
- **远程认证（gateway）**：直接入口按来源 IP 分级（本机总是放行；局域网和白名单可再加访问码，访问码派生的 cookie 在换码后全部失效，输错次数按 IP 限制），并校验 Host 头防 DNS 重绑定。远程入口经隧道进来，每个请求要带平台签名的会话凭证（绑定 aud、用户和会话，可通过心跳下发吊销列表），再加 30 秒有效的 HMAC 网关令牌，用 `jti` 去重防重放。

### 2.7 用自己的 claude.ai 订阅这样用，是否允许？（只引原文）

- [Legal and compliance](https://code.claude.com/docs/en/legal-and-compliance) 的 "Authentication and credential use" 一节：
  - "**OAuth authentication** is intended exclusively for purchasers of Claude Free, Pro, Max, Ultra, Team, and Enterprise subscription plans and is designed to support ordinary use of Claude Code and other native Anthropic applications."
  - "Anthropic does not permit third-party developers to offer Claude.ai login into their own applications, or to route requests through Free, Pro, Max, or Ultra plan credentials on behalf of their users. Moreover, developers may not collect, store, or intermediate Claude.ai credentials or session tokens."
  - "Nor does it prevent an end user from signing in to the unmodified Claude Code binary with their own Claude subscription…"
  - "Advertised usage limits for Pro, Max, and Ultra plans assume ordinary, individual usage of Claude Code and the Agent SDK."
- [Agent SDK overview](https://code.claude.com/docs/en/agent-sdk/overview)："Unless previously approved, Anthropic does not allow third party developers to offer claude.ai login or rate limits for their products, including agents built on the Claude Agent SDK."
- [Consumer Terms](https://www.anthropic.com/legal/consumer-terms)（Effective Oct 8, 2025）把下面这项列为禁止行为："Except when you are accessing our Services via an Anthropic API Key or where we otherwise explicitly permit it, to access the Services through automated or non-human means, whether through a bot, script, or otherwise."
- 文档里的相关事实：不加 `--bare` 的 `claude -p` 会使用订阅登录（因为 bare 模式的说明特意写了 "doesn't use your claude.ai login"，[headless](https://code.claude.com/docs/en/headless#start-faster-with-bare-mode)）；认证优先级里订阅 OAuth 是默认方式，`claude setup-token` 生成的 `CLAUDE_CODE_OAUTH_TOKEN` 是官方给出的 "for CI pipelines and scripts"（[authentication](https://code.claude.com/docs/en/authentication)）。
- **原文能确定的**：Kite 运行的是未修改的 `claude` 二进制，用的是用户自己的登录，不经第三方中转凭证，这和上面的 "end user … signing in to the unmodified Claude Code binary with their own Claude subscription" 一致。Kite 不应该收集、存储或转发 claude.ai 的凭证或 token（中转和 PWA 都不应接触它们）。
- **原文没有明确写的**：没有一句话直接说"个人用 `-p` stream-json 加订阅做远程控制是被允许的"。Consumer Terms 的自动化条款里有 "where we otherwise explicitly permit it"，而官方 headless 文档本身就在讲 `-p` 和订阅登录。是否算 "ordinary, individual usage" 由 Anthropic 判断，本文不下结论。如果需要确定，按 Legal 页面的建议联系 Anthropic。

### 2.8 订阅用量（`/usage`）和上下文占用（`/context`）怎么拿

标注说明：**[文档]** 表示官方文档或 SDK 源码里写明的；**[looklook 实测]** 表示参考实现里的做法和注释；**[推断]** 是本文的推断；**[本机]** 是在 CC 2.1.322 上看到的。

#### (1) 订阅用量：5 小时会话 %、每周全模型 %、每周 Opus（按模型）%、重置时间

| 途径 | 能拿到什么 | 在 `-p` stream-json 里能用吗 | 依据 |
|---|---|---|---|
| **把 `/usage` 当作 prompt 发出去** | 回 `/usage` 结果的那条 assistant 消息带 `usage_report`：`rate_limits.limits[]` 每行有 `kind`（如 `session`、`weekly_all`、`weekly_scoped`）、`group`、`percent`（0–100）、`resets_at`（ISO 8601）、`scope.model.display_name`（按模型的周额度就靠它区分）、`severity`、`is_active`；另有 `extra_usage`（usage credits，单位是货币最小单位）和 `session`（本地估算的成本和 `model_usage`）。官方要求**按 `kind` 分类、不要按显示文字分类，原样渲染服务器给的行**；OAuth token 没有 `user:profile` scope 时 `rate_limits` 为 `null`；类型标为 experimental | **能**。这是最完整、也有文档的途径 | **[文档]** [TS 参考 `SDKUsageReport`](https://code.claude.com/docs/en/agent-sdk/typescript#sdkusagereport)；`/usage` 的说明见 [commands](https://code.claude.com/docs/en/commands)（`/cost`、`/stats` 是它的别名） |
| `rate_limit_event` 消息 | `rate_limit_info.status`（`allowed` / `allowed_warning` / `rejected`）、`resetsAt`（Unix 秒）、`utilization`；Python SDK 还解析出 `rateLimitType`（`five_hour` / `seven_day` / `seven_day_opus` / `seven_day_sonnet` / `overage`）和 overage 相关字段。**只在状态变化时发**，不是定期快照 | 能（被动收到） | **[文档]** [TS `SDKRateLimitEvent`](https://code.claude.com/docs/en/agent-sdk/typescript#sdkratelimitevent)；[Python types.py `RateLimitInfo`/`RateLimitType`](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/types.py)、[message_parser.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/message_parser.py) |
| statusline 的 JSON 输入 | `rate_limits.five_hour` / `seven_day` 的 `used_percentage` 和 `resets_at`（Unix 秒），**没有按模型的周额度**；只对 Pro/Max/Ultra 订阅提供，而且要等会话里第一次 API 响应之后才有；窗口过了 `resets_at` 就被删掉 | statusline 是交互界面的功能。**[推断]** `-p` 下不会运行 statusline，所以 Kite 的无头进程拿不到这份数据 | **[文档]** [statusline](https://code.claude.com/docs/en/statusline) |
| `result` 消息 | 只有本回合或本会话的 token、`total_cost_usd`、`modelUsage`，**没有订阅百分比** | 能，但不是这类数据 | **[文档]** [headless](https://code.claude.com/docs/en/headless#stream-responses)、[TS `ModelUsage`](https://code.claude.com/docs/en/agent-sdk/typescript) |
| 控制请求 | SDK 源码里**没有**专门查订阅用量的 control subtype（TS Query 只有 `accountInfo()`，不含用量） | — | **[文档]** [query.py](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/query.py)、[TS 参考](https://code.claude.com/docs/en/agent-sdk/typescript) |
| `~/.claude.json` 的 `cachedUsageUtilization` | CLI 自己缓存的一份：`accountUuid`、`fetchedAtMs`、`utilization.{five_hour, seven_day, seven_day_opus, seven_day_sonnet, extra_usage, limits, …}`，以及大量混淆过的键名 | 读文件就能拿到，但**没有文档、格式不稳定** | **[本机]**；**[looklook 实测]** 见下 |
| 直接调用 Anthropic 的用量接口 | 用 `.credentials.json` 里的 OAuth token 调 claude.ai 的用量接口 | **[推断]** CLI 背后就是这么取的，但接口没有公开文档，而且第三方代码拿 claude.ai token 去请求违反 2.7 引用的 "may not collect, store, or intermediate Claude.ai credentials or session tokens"。**Kite 不应这样做** | 2.7 |

**looklook 的做法**（`/workspace/looklook-oss/client/src/chat/models.rs`、`claude_profiles.rs`、`provider_quota.rs`、`chat/claude_chat.rs`；只描述行为）：
- 在一个空目录里起一次性进程 `claude -p /usage --no-session-persistence --strict-mcp-config --output-format stream-json --verbose`，超时 30 秒，从输出里找 `usage_report.rate_limits.limits`，按 `kind` 取出 `session`（5 小时）和 `weekly_all`（7 天），`extra_usage` 原样保留。同一个配置目录 2 分钟内最多跑一次。注释说这是"本地命令，不调用模型、不消耗额度"**[looklook 实测]**。
- 也读 `.claude.json` 的 `cachedUsageUtilization`，但只认 `accountUuid` 和当前登录账号一致的那份，两个来源**谁新用谁**。在 Docker 里 `.claude.json` 被挂成目录、写不进去时，就只能用 `/usage` 的结果。
- 代码里写明**不拿 `.credentials.json` 的令牌去问 Anthropic**，理由就是 2.7 的凭证条款。
- 对话进程里收到 `rate_limit_event` 且 `status == "rejected"` 时，记下 `resetsAt`，到时间自动继续这一轮。
- `provider_quota.rs` 只处理**第三方兼容接口**（智谱/Z.ai、Kimi、MiniMax）的套餐查询，用户自己的 Key 直接请求服务商，结果也归一成 `{five_hour, seven_day}`。和 Anthropic 订阅无关。

**给 Kite 的建议**：在已有的长驻 stream-json 进程里，空闲时发一条 `/usage` 作为 user 消息（带 `--no-session-persistence` 的独立短进程更干净，不会污染对话），解析 `usage_report`；平时再用 `rate_limit_event` 做实时提醒。界面上原样渲染 `limits[]` 的各行，这样"每周 Opus"这类按模型的行会跟着服务器自动出现。**[推断]** 需要实测确认：在长驻进程里发 `/usage` 会不会写进 transcript 或影响 `num_turns`。

#### (2) 单会话上下文占用：已用/总量，按系统提示、工具、MCP 工具、记忆文件、消息、自动压缩缓冲细分

| 途径 | 能拿到什么 | `-p` 下 | 依据 |
|---|---|---|---|
| **control 请求 `get_context_usage`** | 和 `/context` 同一份数据：`categories[]`（`id` 取值有 `system_prompt`、`system_tools`、`mcp_tools`、`mcp_instructions`、`memory_files`、`skills`、`custom_agents`、`messages`、`autocompact_buffer`、`free_space` 等；每项有 `name`、`tokens`、`kind: used/free/buffer/deferred`）、`totalTokens`、`maxTokens`（扣掉自动压缩缓冲后的有效上限）、`rawMaxTokens`、`percentage`、`model`、`isAutoCompactEnabled`、`autoCompactThreshold`、`memoryFiles[]`、`mcpTools[]`、`agents[]`、`systemPromptSections`、`gridRows` 等。`detail: 'full'`（默认）会额外发 **token-counting API 请求**，这些请求不出现在消息流里；`detail: 'summary'` 只用上一次响应的 usage 加本地估算，不发请求 | **能**（宿主→CLI 的 control_request） | **[文档]** [TS `SDKControlGetContextUsageResponse`](https://code.claude.com/docs/en/agent-sdk/typescript#sdkcontrolgetcontextusageresponse)；[Python types.py `ContextUsageResponse`](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/types.py)、[query.py `get_context_usage`](https://github.com/anthropics/claude-agent-sdk-python/blob/main/src/claude_agent_sdk/_internal/query.py) |
| 把 `/context` 当作 prompt 发出去 | 回结果的 assistant 消息带 `context_usage`（`SDKContextUsage`：`model`、`total_tokens`、`raw_max_tokens`、`percentage`、`over_limit`、`categories`、`mcp_tools`、`memory_files`、`agents`、`skills`），不含 `color`、`gridRows` 这类显示字段 | 能 | **[文档]** [TS `SDKContextUsage`](https://code.claude.com/docs/en/agent-sdk/typescript#sdkcontextusage) |
| `result.modelUsage[model].contextWindow` | 每个模型的窗口大小（还有 `maxOutputTokens`），**没有分项** | 能 | **[文档]** [TS `ModelUsage`](https://code.claude.com/docs/en/agent-sdk/typescript) |
| assistant 消息的 `message.usage` | `input_tokens + cache_creation_input_tokens + cache_read_input_tokens` 就是当前上下文的总量（statusline 文档给的就是这个口径） | 能（stream-json 和 transcript 里都有） | **[文档]** [statusline 的 context window fields](https://code.claude.com/docs/en/statusline#context-window-fields) |
| statusline JSON | `context_window.{total_input_tokens, context_window_size, used_percentage, current_usage}`；v2.1.336 起 `used_percentage` 以**自动压缩窗口**为分母 | 交互模式才有（同上，**[推断]**） | **[文档]** [statusline](https://code.claude.com/docs/en/statusline) |
| transcript JSONL | assistant 记录的 `message.usage`；`compact_boundary` 记录的 `compactMetadata.preTokens/postTokens` | 读文件可以拿到，但格式是 internal 的 | **[本机]**；**[looklook 实测]** |

**looklook 的做法**：不调用 `get_context_usage`，只算总量、不做分项。分子是 transcript 里最近一条主线 assistant 消息的 `input_tokens + cache_creation_input_tokens + cache_read_input_tokens`；手动压缩之后改用 `compact_boundary` 的 `compactMetadata.postTokens`（注释说是 2.1.309 实测，旧版不写这个字段时就先不显示）。分母优先用 `result.modelUsage[*].contextWindow`（按模型记住并持久化，客户端重启后也能用），拿不到时退回模型目录里的 `max_input_tokens`（`chat/transcript.rs`、`chat/mod.rs`、`chat/claude_chat.rs`、`chat/models.rs`）。`claude_prices.rs` 和上下文无关：它从本机 Claude Code 程序里内置的模型价格表解析价格，用于算成本，认不出来时退回 models.dev。

**给 Kite 的建议**：顶栏的"上下文 %"用 assistant `usage` 加 `modelUsage.contextWindow` 实时计算，不产生额外请求；用户点开详情时再发一次 `get_context_usage`。默认用 `detail:'summary'`，避免额外的 token-counting 请求；需要精确分项时再用 `'full'`。注意 `-p` 默认开启自动压缩，`maxTokens` 和 `rawMaxTokens` 的差就是 autocompact buffer。

---

## 3. iPhone PWA 约束（Apple / WebKit 一手资料）

### 3.1 Web Push

| 约束 | 内容 | 来源 |
|---|---|---|
| 版本 / 安装 | iOS / iPadOS **16.4+**，**只有加到主屏幕的 web app** 才能申请推送；manifest 的 `display` 必须是 `standalone` 或 `fullscreen`，否则只会存成书签 | [WebKit blog 13878](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/) |
| 用户手势 | 必须在用户手势（点按钮）的事件处理函数里**立即**调用订阅 | [Apple: Sending web push…](https://developer.apple.com/documentation/usernotifications/sending-web-push-notifications-in-web-apps-and-browsers) |
| 必须显示 | "Safari doesn't support invisible push notifications"。service worker 收到推送后不立即显示通知的话，**Safari 会撤销推送权限** | 同上 |
| payload | 上限 **4 KB**（`PayloadTooLarge`）；VAPID JWT 的 `sub` 必须是 URL 或 `mailto:`，`exp` 不能超过一天，JWT 刷新不要快于每小时一次；支持 `TTL`（最多存 30 天）、`Urgency`（`high` 表示立即送达）、`Topic`；410 表示订阅失效 | 同上 |
| 网络 | 服务器要能访问 `https://*.push.apple.com`；不需要 Apple 开发者账号 | 同上；[WebKit 13878](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/) |
| 角标 / Focus | Badging API（`setAppBadge`）在 16.4 可用，推送处理时也能调用；通知受 Focus 模式管理，权限按每个 web app 单独设置 | [WebKit 13878](https://webkit.org/blog/13878/web-push-for-web-apps-on-ios-and-ipados/) |
| Declarative Web Push | iOS / iPadOS 18.4 起支持：payload 带 `"web_push": 8030`、`notification.title`、`navigate`，**不需要 service worker** 也能显示；`app_badge` 用来更新角标；兼容旧格式 | [WebKit blog 16535](https://webkit.org/blog/16535/meet-declarative-web-push/) |

**对 Kite 的含义**：推送只用来"叫醒"用户，正文要短（例如"Bash 需要审批：npm test"），完整内容等打开 App 后通过 WS 拉取。payload 用 RFC 8291 加密，Apple 推送服务看不到内容。审批不能在通知里直接完成：iOS Web Push 没有 action 按钮的权威文档支持，暂按"点通知进 App 再审批"设计。

### 3.2 Passkey（WebAuthn）

- passkey 通过 **iCloud 钥匙串同步**，iCloud 钥匙串是端到端加密的，"not known to Apple"；需要开启双重认证（[Apple 支持 102195](https://support.apple.com/en-us/102195)、[iPhone 使用手册](https://support.apple.com/guide/iphone/use-passkeys-to-sign-in-to-apps-and-websites-iphf538ea8d0/ios)）。
- **在 Windows 浏览器上用 iPhone 里的 passkey**：在登录页选 "Other options / Passkey from nearby device"，扫描屏幕上的 QR 码，"The passkey that's saved to iCloud Keychain completes the sign-in automatically"（[iPhone 使用手册](https://support.apple.com/guide/iphone/use-passkeys-to-sign-in-to-apps-and-websites-iphf538ea8d0/ios)）。微软文档："both the Windows device and the mobile device **must have Bluetooth enabled and connected to the Internet**"，靠蓝牙确认两台设备物理接近，passkey 本身不会被复制（[Microsoft Learn: passkeys in Windows](https://learn.microsoft.com/en-us/windows/security/identity-protection/passkeys/)）。
- **对 Kite 的含义**：RP ID 固定为中转的域名。在 iPhone 上注册的 passkey 会同步到用户的其他 Apple 设备；Windows 电脑没有蓝牙时扫码登录会失败，所以要保留备用登录方式（例如第二个 passkey 或硬件密钥）。
- 存储：主屏幕 web app 的配额和浏览器一样；`navigator.storage.persist()` 会根据"是否以主屏幕 web app 打开"这类启发式决定是否批准（[WebKit blog 14403](https://webkit.org/blog/14403/updates-to-storage-policy/)）。Collie 的实践是主屏幕 App 和 Safari 的存储分开，所以配对要在主屏幕 App 里做（[Collie README](https://github.com/AltanS/collie#readme)，这一条没有 Apple 一手文档）。

### 3.3 安全区和键盘 / 视口

- 安全区：在 viewport 里写 `viewport-fit=cover`，再用 `env(safe-area-inset-top|right|bottom|left)`；建议写成 `max(12px, env(safe-area-inset-bottom))`，避免 inset 为 0 时内容贴边（[WebKit blog 7929](https://webkit.org/blog/7929/designing-websites-for-iphone-x/)）。
- 键盘：iOS 上软键盘**只缩小 visual viewport，不改变布局视口**，键盘会盖住页面底部，这对聊天输入框很不友好（[WebKit bug 259770](https://bugs.webkit.org/show_bug.cgi?id=259770)）。`interactive-widget` 的 viewport 属性已在 WebKit 实现，列在 Safari 27.3 Beta 的发布说明里（[standards-positions #65](https://github.com/WebKit/standards-positions/issues/65)），但 bug 讨论里有人反映 `resizes-content` 在 beta 上表现不对（[bug 259770](https://bugs.webkit.org/show_bug.cgi?id=259770)）。**实现建议**：用 `visualViewport` 的 resize 和 scroll 事件计算键盘高度来定位输入栏，再把 `interactive-widget=resizes-content` 作为渐进增强。

### 3.4 后台时的 WebSocket

- Apple 没有文档承诺 web app 在后台能执行代码或保持连接。官方唯一的后台唤醒途径是 Web Push：由 service worker 处理，而且必须显示通知（[Apple Web Push 文档](https://developer.apple.com/documentation/usernotifications/sending-web-push-notifications-in-web-apps-and-browsers)）。
- 公开的 WebKit bug 显示：Safari 和主屏幕 App 进入后台约 10 秒后再回来，新建的 `ws://`（局域网 IP）WebSocket 会一直停在 CONNECTING，只有整页刷新能恢复（[bug 308073](https://bugs.webkit.org/show_bug.cgi?id=308073)，NEW，iOS 26）；iOS 15 也有过从后台恢复后连接失败的回归（[bug 228296](https://bugs.webkit.org/show_bug.cgi?id=228296)）。
- **对 Kite 的含义**：① 默认认为进入后台时连接就断了，在 `visibilitychange` 或 `pageshow` 时主动重连，并按序号补发缺失的消息（服务端保留最近事件，按 seq 续传）；② 只用 `wss://` 加域名，不用裸 IP 加 `ws://`（bug 308073 的评论里有人说用域名能绕过）；③ 加一个超时检测：连接几秒还没 open 就丢弃重建，实在不行就整页刷新；④ 审批状态以服务端为准，客户端重连后重新拉取所有等待中的请求。

---

## 4. 给 Kite 的设计输入（汇总）

1. agent 进程用 `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio [--resume <id>]`，自己实现 control 协议（Rust 里大约几百行）：请求按 id 配对，答复 `can_use_tool` 时不设超时。
2. 审批 UI 有四种卡片：普通工具（允许一次 / 本会话允许 / 拒绝并附理由）、AskUserQuestion（单选、多选加 Other）、ExitPlanMode（三选一）、MCP elicitation。
3. 链路：agent 和 PWA 都向 VPS 中转发 `wss://` 出站连接；中转只做路由和 Web Push；可选 Noise NK 端到端加密，agent 公钥在首次配对时用 QR 码传给手机。
4. 认证：用 passkey 登录中转（RP ID 就是中转域名），会话放在 HttpOnly cookie 里；agent 用一对长期密钥加签名挑战向中转认证；**任何环节都不碰 claude.ai 凭证**。
5. 推送内容最少化，4 KB 以内并加密；每条都必须显示；用户在前台看着时改用页面内提示。
6. 只把 JSONL 当作历史回放的数据源，解析时容错；实时内容以 stream-json 为准。
