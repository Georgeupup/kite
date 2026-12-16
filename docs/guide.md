# Kite 使用与部署手册

> 首页说明见 [README](../README.md)。这里是完整的安装、部署、共享和目录参考。

## 新电脑一键安装（Linux x86_64 / arm64）

```bash
curl -fsSL https://bykite.app/install.sh | sh                     # 安装或升级
curl -fsSL https://bykite.app/install.sh | sh -s -- --uninstall   # 卸载（同时在服务器上移除这台电脑）
```

不要 root：下载对应架构的静态程序（含网页）并校验 SHA-256，装到 `~/.local/lib/kitecode`，
设置写在 `~/.config/kite/agent.env`（会话根目录默认 `$HOME`，本机网页 `127.0.0.1:8000`，被占用就往后找），
提示用 Kite 账号登录，再装成 systemd 用户服务开机自启（没有 systemd 就在后台跑）。新电脑要先装好 Claude Code 并登录。

发布新版：`deploy/release-agent.sh`（本机要有 musl-tools 和 clang），打包两种架构传到服务器 `/var/www/kite-dl`，
Caddy 在 `bykite.app` 上把 `/install.sh` 和 `/dl/*` 直接当文件提供，其余照旧转给 kite-relay。

## 运行（从源码）

```bash
cd web && npm ci && npm run build && cd ..     # 网页 → web/dist
cargo build --release                          # → target/release/kitecode
./target/release/kitecode                    # 默认监听 0.0.0.0:8000，只允许在 /workspace 下开会话
```

启动时打印一条带 `?k=…` 的链接：从别的机器（包括 Docker 宿主机）第一次打开要用这条链接，之后靠 Cookie。
本机（127.0.0.1）访问不用令牌。令牌存在 `~/.local/share/kite/local-token`，删掉它重启就会换一个。

常用参数（也可以用环境变量）：

| 参数 | 环境变量 | 默认 |
|---|---|---|
| `--listen` | `KITE_LISTEN` | `0.0.0.0:8000` |
| `--root` | `KITE_ROOT` | `/workspace` |
| `--model` | `KITE_MODEL` | claude 自己的默认 |
| `--idle-mins` | `KITE_IDLE_MINS` | `30`（空闲多久关掉 claude 进程，再发消息会自动接上） |

开发网页：`kitecode` 跑着的时候在 `web/` 里 `npm run dev`，打开 http://localhost:5173 。

## 外网访问：kite-relay

```
手机 ──HTTPS──▶ bykite.app（Caddy）──▶ kite-relay 127.0.0.1:18080 ◀══wss══ 本机 kitecode
```

服务器（甲骨文 ARM，Ubuntu）：

- 程序：本机运行 `deploy/build-relay.sh` 交叉编译（`aarch64-unknown-linux-musl`，静态链接）、传上去、重启服务。
- 服务：`deploy/kite-relay.service` → `/etc/systemd/system/`，用户 `kite-relay`，数据在 `/var/lib/kite-relay/db.json`。
- Caddy：`deploy/Caddyfile` → `/etc/caddy/Caddyfile`。

账号（不开放注册，都在服务器上用 sudo 运行）：

| 命令 | 作用 |
|---|---|
| `kite-relay invite` | 新建账号的一次性链接（30 分钟有效），打开后自己设用户名和密码 |
| `kite-relay reset 用户名` | 重设密码的一次性链接；设完以后所有浏览器要重新登录 |
| `kite-relay users` | 列出用户、电脑、登录的浏览器数 |
| `kite-relay remove 用户名` | 删除用户 |
| `kite-relay share 主人 电脑名 朋友` | 把主人的一台电脑共享给另一个账号（设置页里也能加） |
| `kite-relay unshare 主人 电脑名 朋友` | 取消共享，朋友开着的连接马上断开 |

电脑：`kitecode login` 输入用户名、密码、电脑名，令牌存在 `~/.local/share/kite/relay.json`；正在运行的 agent
几秒内自己连上，不用重启。`kitecode status` 看状态，`kitecode logout` 退出并在服务器上移除这台电脑。

缓存：电脑发来的 `immutable` 文件（`/assets/` 下带哈希的 JS、CSS、字体，对话图片 `/img/`）按“电脑 + 路径”（图片再加上账号）存在 kite-relay
内存里（上限 128 MB），电脑一连上就把首页引用的文件预先拉一遍；`index.html` 每次仍去电脑确认。命中的响应带 `x-kite-cache: hit`。

安全：密码 Argon2id，会话和设备令牌只存 SHA-256；同一用户名连错 5 次锁 15 分钟，同一 IP 一小时错 20 次锁一小时；
改状态的请求和浏览器的 `/ws` 都要求同源 `Origin`。设置页能看到登录过的浏览器、一键退出其他设备。

## 共享给朋友

主人在设置页“共享给朋友”里：点“邀请朋友”生成注册链接（24 小时有效、用一次作废，每人最多同时 5 条，只有名下有电脑的账号能生成）
发给朋友；朋友建好账号后把用户名发回来，填进“添加朋友”；再点“生成”给朋友们生成一个共享用的 Claude 令牌（主人自己的账号，
agent 在后台跑 `claude setup-token`，令牌直接存在电脑上）。朋友登录后就能选这台电脑，但只看得到自己的会话，主人也看不到朋友的。设计见 [decisions.md](decisions.md) #22。

- 每个朋友一个 Linux 用户 `kite<UID>`（UID 60100 起，记在 `<数据目录>/friends.json`，容器重建后 agent 启动时补建），
  家目录兼工作目录 `/workspace/friends/<用户名>`（700）。claude 以这个用户运行，环境变量清空，令牌走 `CLAUDE_CODE_OAUTH_TOKEN`。
- 需要 kitecode 以 root 运行。容器里没有命名空间权限，隔离只靠用户和文件权限，所以有朋友时 agent 每分钟：
  - 用 iptables（链 `KITE_FRIENDS`）限制朋友的 UID：网络只能经 mihomo 的 TUN（`KITE_FRIEND_EXIT`，默认 `mihomo0`）出去，
    只放行 TCP 和发往 53 端口的 DNS（mihomo 对名叫 looklook 的进程的 UDP 直连，所以别的 UDP 不行）；防火墙里给别的程序开的
    直连地址（looklook 白名单、上游代理服务器）一律拒绝（mihomo 对 looklook.dev 直连）；`eth0` 直连拒绝；本机的 agent 端口和
    `KITE_FRIEND_BLOCK`（默认 9090、1234、7890）拒绝。规则对不上时先建好新链再换掉旧链，不留空档；
  - 去掉 `/workspace` 里每一项（`friends` 除外）、`/tmp` 里 root 的东西、`/etc/mihomo` 的“其他人”权限（`KITE_FRIEND_PRIVATE`）。
- 本机免登录只认 root 发起的连接（看 `/proc/net/tcp` 里连接的属主）。
- relay 只把朋友转给声明了 `x-kite-spaces: 1` 的 agent，旧版 agent 不会把朋友当成主人。
- 上传文件：侧栏项目那一行、新建会话旁边的上传按钮把文件存进项目文件夹；对话输入框的 + 号是只给这次对话用的附件（图片直接给 Claude 看，其他文件放附件目录，claude 用 `--add-dir` 读）。单个最多 1GB，`.zip` 自动解压；朋友的上传以他的 Linux 用户写入。见 #24。
- 朋友仍然看得到：进程列表里的命令行、系统里本来就公开的文件、主人的 Claude 令牌（在他自己进程的环境变量里）。

## 测试

```bash
cargo test            # agent：协议、会话状态、历史记录解析、令牌、空间隔离
cd web && npm test    # 网页：对话解析
# 真的建一个朋友用户、在 E 盘上改归属、试防火墙，跑完清理（要 root）
KITE_TEST_BASE=/workspace/.kite-test cargo test -p kitecode provision_real -- --ignored
```

## 目录

| 位置 | 内容 |
|---|---|
| `agent/src/claude.rs` | 一个 claude 子进程：stream-json 读写、控制请求配对、退出处理 |
| `agent/src/hub.rs` | 会话中枢：会话状态（等你处理 / 正在干活 / 空闲）、审批答复、空闲回收、广播 |
| `agent/src/history.rs` | 读 `~/.claude/projects` 里的历史会话（格式是内部的，处处容错） |
| `agent/src/usage.rs` | 订阅额度：`claude -p /usage` 的结构化结果，缓存 2 分钟 |
| `agent/src/server.rs` | 静态网页 + `/ws`，访问令牌 |
| `agent/src/relay.rs` | `kitecode login/logout`，连 kite-relay、把转来的请求交给本机路由 |
| `relay/src/` | kite-relay：账号（`db.rs`）、文件缓存（`cache.rs`）、网页和接口（`web.rs`）、电脑连接的多路复用（`tunnel.rs`）、登录等小页面（`page.html`） |
| `web/src/lib/` | 连接与状态（`store.ts`）、对话解析（`transcript.ts`） |
| `web/src/ui/` | 首页三页、对话页、审批卡片、额度/上下文/新会话面板 |
| `prototype/ui/` | 界面原型（用完即弃） |
| `docs/` | 设计决定、前期调研 |
