# Kite · 风筝

电脑上的 Claude Code 在飞，线在你手里。用手机或任意浏览器看进度、回消息、批准操作、查额度和上下文。只给自己用。

```
浏览器 ──WebSocket──▶ kite-agent（Rust，本机 :8000）──stdin/stdout JSON──▶ claude -p（每个会话一个进程）
```

第二阶段会加上甲骨文服务器上的 `kite-relay`（账号密码登录 + 转发），手机在外面也能用。

## 运行

```bash
cd web && npm ci && npm run build && cd ..     # 网页 → web/dist
cargo build --release                          # → target/release/kite-agent
./target/release/kite-agent                    # 默认监听 0.0.0.0:8000，只允许在 /workspace 下开会话
```

启动时打印一条带 `?k=…` 的链接：从别的机器（包括 Docker 宿主机）第一次打开要用这条链接，之后靠 Cookie。
本机（127.0.0.1）访问不用令牌。令牌存在 `~/.local/share/kite/local-token`，删掉它重启就会换一个。

常用参数（也可以用环境变量）：

| 参数 | 环境变量 | 默认 |
|---|---|---|
| `--listen` | `KITE_LISTEN` | `0.0.0.0:8000` |
| `--root` | `KITE_ROOT` | `/workspace` |
| `--model` | `KITE_MODEL` | claude 自己的默认 |
| `--public-listen` | `KITE_PUBLIC_LISTEN` | 不开（给反向代理 / 隧道用，比如 `127.0.0.1:8001`；这个端口上一律要令牌） |
| `--idle-mins` | `KITE_IDLE_MINS` | `30`（空闲多久关掉 claude 进程，再发消息会自动接上） |

开发网页：`kite-agent` 跑着的时候在 `web/` 里 `npm run dev`，打开 http://localhost:5173 。

## 临时外网访问（relay 写好之前）

```
手机 ──HTTPS──▶ 服务器 Caddy ──▶ 127.0.0.1:18000 ══ssh -R══▶ 本机 127.0.0.1:8001（kite-agent --public-listen）
```

- 服务器：`deploy/Caddyfile` 放到 `/etc/caddy/Caddyfile`；iptables 和云控制台安全列表放行 80、443。
- 本机：`setsid deploy/tunnel.sh >> /tmp/kite-tunnel.log 2>&1 < /dev/null &`（`~/.ssh/config` 里要有 `oracle` 这台主机）。
- 第一次在手机上打开 `https://<域名>/?k=<令牌>`，令牌在 `~/.local/share/kite/local-token`。

## 测试

```bash
cargo test            # agent：协议、会话状态、历史记录解析、令牌
cd web && npm test    # 网页：对话解析
```

## 目录

| 位置 | 内容 |
|---|---|
| `agent/src/claude.rs` | 一个 claude 子进程：stream-json 读写、控制请求配对、退出处理 |
| `agent/src/hub.rs` | 会话中枢：会话状态（等你处理 / 正在干活 / 空闲）、审批答复、空闲回收、广播 |
| `agent/src/history.rs` | 读 `~/.claude/projects` 里的历史会话（格式是内部的，处处容错） |
| `agent/src/usage.rs` | 订阅额度：`claude -p /usage` 的结构化结果，缓存 2 分钟 |
| `agent/src/server.rs` | 静态网页 + `/ws`，访问令牌 |
| `web/src/lib/` | 连接与状态（`store.ts`）、对话解析（`transcript.ts`） |
| `web/src/ui/` | 首页三页、对话页、审批卡片、额度/上下文/新会话面板 |
| `prototype/ui/` | 界面原型（用完即弃） |
| `docs/` | 设计决定、前期调研 |
