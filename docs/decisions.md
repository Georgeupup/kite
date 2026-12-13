# Kite 设计决定

Kite（风筝）：电脑上的 Claude Code 在飞，线在手机上。出门在外用 iPhone 浏览器随时看进度、回一句、批准操作。
只给自己用，不对外提供服务。

## 已定（2026-12-10）

| # | 决定 | 理由 |
|---|---|---|
| 1 | 只管 WSL/容器里的 `claude` 命令行，不管 Windows 原生 | hooks、进程管理在 Linux 下最省事 |
| 2 | 后端 Rust（电脑端 agent + 甲骨文 relay），前端 React，做成 iPhone PWA | 单二进制、省内存；浏览器只能跑 JS |
| 3 | 第一版信任甲骨文：Caddy 做 HTTPS + 登录；协议按“服务器只转发”设计，第二版加端到端加密 | 服务器是自己的；先跑通再加密 |
| 4 | 不复用 clidesk、不拷 looklook（AGPL）代码，从零写 | 用户决定 |
| 5 | 第一版范围：会话列表（等你处理/正在干活/刚结束）、看对话、发消息和图片、批准/拒绝/回答、选目录新开会话、终端视图兜底。文件、diff、多台电脑放第二版 | 先把“在外面回 Claude 一句”做扎实 |
| 6 | 通知用 PWA Web Push（iPhone 需“添加到主屏幕”，iOS 16.4+） | 不依赖第三方推送 |
| 7 | 风格：苹果式简约，用 `apple-design` skill 对照 HIG 评审；先用 `prototype` 出几版让用户在 iPhone 上挑 | 用户偏好 |

| 8 | 驱动方式：`claude -p --input-format stream-json --output-format stream-json --permission-prompt-tool stdio`（looklook 也是这样），代码从零写 | 审批是结构化请求，会话与终端 `--resume` 互通 |
| 9 | 账号体系仿照 looklook：账号在 relay 上；浏览器用账号密码登录（可多设备），电脑端 agent 用同一账号登录一次换设备令牌 | 用户要求；同账号任意设备都能访问那台电脑 |
| 10 | 多会话并行，每会话一个 claude 进程，空闲 30 分钟关进程，再发消息自动 `--resume` | 省内存 |
| 11 | 手机新开会话的根目录可配置，默认 `/workspace` | 防手滑 |
| 12 | 新会话默认权限模式“每次询问”，卡片上有“本会话不再询问” | 不在电脑前更稳 |
| 14 | 账号：relay 上不开放注册，用服务器命令建账号；浏览器账号密码登录，30 天免登录，多设备；电脑端 `kite login` 换设备令牌（不存密码，可吊销）；数据结构支持多台电脑 | 仿照 looklook |
| 15 | 不做二次验证。补偿措施：强密码（≥12 位）、登录失败限速与锁定、新设备登录时推送通知、网页上可一键踢掉所有设备 | 用户决定，不增加登录步骤 |
| 16 | 电脑本地入口：agent 监听容器 8000 端口（已映射到宿主机），本机访问免登录；外网走 `https://kite.aixiaoli.fun` | 不用改 Docker |
| 13 | 常驻方式参照 looklook：容器 `entrypoint.sh` 里的 `kite_autostart` 调 `/usr/local/bin/kite-autostart.sh`，拉起 agent（退出 5 秒后重启）和 `deploy/tunnel.sh`；`KITE_AUTOSTART=0` 可关（2026-12-11 起） | 容器无 systemd |

## 环境事实

- 电脑：Windows + Docker Desktop（WSL2），Claude Code 跑在 Ubuntu 24.04 x86_64 容器里；容器 PID 1 是 mihomo 代理，**没有 systemd**。
- 服务器：甲骨文 美国 Phoenix，ARM（aarch64），Ubuntu 22.04，2 核 12G。
- 域名：aixiaoli.fun，解析在阿里云；计划子域名 `kite.aixiaoli.fun`，A 记录直连，不走 CDN。
- 手机：iPhone。
- 容器只向宿主机发布了 1234（looklook 在用）和 8000（目前空闲）；`entrypoint.sh` 的 iptables 只放行这两个端口的回包。looklook 由 `entrypoint.sh` 里的 `looklook_autostart` 拉起。

## 调研带来的约束（见 docs/research/prior-art.md）

- agent 必须应答 `can_use_tool`：v2.1.302 起 `-p` 默认是手动审批模式，没人应答的工具调用会被拒绝；这个请求可以一直挂着，正好等手机处理。
- `-p` 不弹信任提示就会跑项目的 hooks 和 MCP，所以手机端只允许在配置的根目录下开会话。
- 对话记录 JSONL 官方说是内部格式、会变；只用来列历史会话，实时状态以 stream-json 事件为准，agent 自己存事件流。
- 额度：在会话里发 `/usage` 拿 `usage_report.rate_limits`（实验性）；上下文：`get_context_usage` 控制请求或 `/context`。agent 不读、不碰 OAuth 令牌。
- iPhone：输入栏按 `visualViewport` 定位；后台会断 WebSocket，`visibilitychange` 时重连，按序号补发漏掉的事件；推送订阅必须在点击里发起，每条推送都要显示。
- 第二版端到端加密参考 Ovis：Noise NK，扫码拿电脑公钥。

## 待定

见对话中的下一轮问题。
