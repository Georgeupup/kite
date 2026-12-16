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
| 16 | 电脑本地入口：agent 监听容器 8000 端口（已映射到宿主机），本机访问免登录；外网走 `https://bykite.app` | 不用改 Docker |
| 17 | 多个 Claude 账号（2026-12-12）：每个账号一个 `CLAUDE_CONFIG_DIR`（`<数据目录>/accounts/<ID>/`），`projects`、设置、技能、插件等软链接回 `~/.claude`，只有登录状态各自的；会话记住用哪个账号，额度用完时在对话里换账号 = 停掉进程、用新账号的目录 `--resume` 同一个会话号，并自动发一句“继续”。登录走 `claude auth login`（Kite 只转发登录链接和授权码，不碰令牌）。换账号后第一轮没有提示词缓存 | 对话记录同一份，换账号不丢上下文；官方多账号做法 |
| 18 | 设置页（2026-12-12，手机第四个标签、电脑侧栏齿轮）：账号管理；预测下一句（默认关，要两处都开：启动时 `--settings '{"promptSuggestionEnabled":true}'` + `initialize` 的 `promptSuggestions`，且 `initialize` 必须先于第一条消息）；上下文长度 = `CLAUDE_CODE_AUTO_COMPACT_WINDOW`（10 万–100 万，默认按模型）、自动压缩开关 = `DISABLE_AUTO_COMPACT`。存在 `<数据目录>/settings.json`，改了以后空闲进程立即关掉、下次发消息用新设置接上 | 让用户自己权衡效果和 token 消耗 |
| 19 | 公式显示（2026-12-13）：claude 启动时加 `--append-system-prompt`，说明输出在 Kite 里按 Markdown + KaTeX 显示，让它用 `$…$` / `$$…$$` 写公式（不加的话它按终端习惯写 Unicode 纯文本）；前端 `md()` 识别 `$$…$$`、`\[…\]`、`$…$`、`\(…\)`，`$` 两头要紧贴内容、右边不跟字母数字，代码里不识别，`\$` 是字面的 `$`。KaTeX 只在消息里有公式时才按需加载。同日加 GFM 表格：列数以 `|---|` 分隔行为准，按 `|` 切出的格数对不上时（正文里有 `||x||`）改成只在两边有空格的 `|` 处切；手机上表格在框内横向滑动 | 手机上看数学推导和对比表；不拖慢首屏 |
| 13 | 常驻方式参照 looklook：容器 `entrypoint.sh` 里的 `kite_autostart` 调 `/usr/local/bin/kite-autostart.sh`，拉起 agent（退出 5 秒后重启）；2026-12-14 起不再拉 `deploy/tunnel.sh`（改用 kite-relay）；`KITE_AUTOSTART=0` 可关（2026-12-11 起） | 容器无 systemd |
| 20 | kite-relay 落地（2026-12-14）：外网改走服务器上的 kite-relay，ssh 隧道和令牌链接停用。账号用 `kite-relay invite` 生成的一次性链接自己设（密码不经过命令行和聊天）；电脑 `kite-agent login` 换设备令牌，agent 主动连 `wss://bykite.app/api/agent/ws`，浏览器的 GET 和 `/ws` 在这一条连接上多路复用，网页文件仍由电脑提供（版本和 agent 一致）；选中的电脑记在 Cookie，只有一台时自动选。新设备登录推送等 Web Push 做了再加，先在设置页列出登录的浏览器 | 实现 #9、#14、#15 |
| 21 | 定时触发对话（2026-12-15）：设置页“定时开窗”，每天在设好的时间点（默认 7、12、17、22 点，按 10–12、14–17、20–24 点上班排）给每个登录的 Claude 账号发一句，让 5 小时额度窗口提前开始计时。时间按网页那边的时区（`tz_offset`；电脑是洛杉矶时区）。发前先跑 `/usage`：窗口已重置就马上发；还开着就改在重置后 30 秒唤醒一次（窗口按秒算，不取整点），唤醒时间存 `warmup-wakes.json`，重启不丢、过时 30 分钟作废、关掉功能就清空；唤醒时已经有新窗口（你自己先发了消息）就不发（2026-12-15 起，之前是直接跳过）。发的是 Haiku、无工具、`--setting-sources ""`、`--no-session-persistence`，约 600 token。默认关；只记最近一次结果，存内存 | 上班时段每段都拿到新额度；不留会话记录、不混进会话列表 |
| 22 | 共享电脑给朋友（2026-12-15）：relay 上一台电脑有一个主人（登录它的账号），主人可以把别的 Kite 账号加成成员。朋友的账号由主人在设置页“邀请朋友”生成注册链接（24 小时、一次性、每人最多同时 5 条，只有名下有电脑的账号能生成），朋友注册后把用户名发回来，主人再“添加朋友”。成员只看得到自己的会话，主人也看不到成员的；设置、Claude 账号、定时开窗只有主人能用。隔离靠 Linux 用户（容器没有建命名空间的权限，bwrap 和 Claude Code 的 sandbox 都用不了）：每个成员一个 Linux 用户（`kite<UID>`，UID 从 60100 起、记在 `<数据目录>/friends.json`，容器重建后 agent 启动时按它补建），家目录兼工作目录 `/workspace/friends/<名字>`（700），对话记录也在里面；claude 以这个用户身份运行，环境变量清空后只给必要的几个（agent 的环境里有代理账号密码）。大家共用主人的 Claude 账号和同一个令牌：主人在设置页点“生成”，agent 用 `script` 给 `claude setup-token` 一个伪终端在后台跑，授权链接转给网页、授权码转回去，令牌直接存进 `<数据目录>/friend-token`，不经过网页（也能手动贴）；不复用主人现有的登录，因为刷新令牌会轮换，两份副本会互相顶掉；成员的 claude 用 `CLAUDE_CODE_OAUTH_TOKEN`（成员能看到这个令牌，不想共享了就吊销）。额度由 agent 以 root 身份查。补的口子：本机免登录只认 root 发起的连接（查 `/proc/net/tcp` 里连接的 UID）；iptables 拒绝成员 UID 连本机的 agent 端口、9090（mihomo 控制）、1234（looklook）、7890（代理）；成员的网络只能经 mihomo 的 TUN 出去（只放行 TCP 和 DNS；防火墙里的直连白名单、上游代理服务器、`eth0` 直连、其他 UDP 都拒绝，因为 mihomo 对 looklook.dev 和名叫 looklook 的进程的 UDP 是直连的）。2026-12-15 实测：朋友出口 IP 与主人相同（上游代理），DNS 走 mihomo fake-ip。relay 只把成员转给声明支持隔离的 agent（`x-kite-spaces`），旧版 agent 不会把成员当成主人 | 用户要让熟人帮忙操作电脑；Claude 能运行任意命令，只在界面上分开挡不住越权读文件 |
| 23 | 改名（2026-12-16）：电脑上的程序 `kite-agent` 改叫 `kitecode`（命令、crate、安装目录 `~/.local/lib/kitecode`、用户服务 `kitecode.service`、安装包 `kitecode-linux-<arch>.tar.gz`）。设置 `~/.config/kite`、数据 `~/.local/share/kite`、环境变量 `KITE_*`、`kite-relay` 不改名，升级不用重新登录。安装脚本遇到旧的 kite-agent 会停掉、去掉自启并删掉旧程序 | 用户要求 |
| 24 | 上传文件（2026-12-16）：两个入口。① 对话输入框的 + 号：附件，只给这次对话用——常见格式的图片直接发给 Claude 看，其他文件（文档、表格、压缩包……）传到这个空间的附件目录（主人在 Kite 数据目录 `attachments/`，朋友在家目录 `.kite-attachments/`，每次上传一个子目录，放 30 天清掉），消息后面自动附“[附件：完整路径]”；claude 启动时 `--add-dir=<附件目录>` 允许读那里，不用再批准。拖进来、粘贴的同样算附件。② 侧栏（电脑和手机）每个项目那一行、新建会话旁边的上传按钮：存进项目文件夹，进度浮在页面上（手机顶部、电脑右下角），和对话无关。单个文件最多 1GB，`.zip` 收齐后自动解压（压缩包里只有一个文件夹就用它，否则用压缩包的名字；压缩包本身删掉；GBK 文件名按中文 Windows 解；跳过 `__MACOSX`、符号链接、`..`；解压后最多 8GB / 20 万个文件）。网页切 8MB 一块 `PUT /up`，relay 用二进制帧转给声明了 `x-kite-upload: 1` 的 agent；agent 按已收到的长度接着收（断网重传、回执丢了重发都没事），重名不覆盖（加 ` (2)`）。朋友的上传在单独线程里把 fsuid/fsgid 换成他的 Linux 用户再写，权限由系统检查。发消息时自动附一句“我上传了文件到当前目录：…” | 朋友的文件不在主人电脑上，要能传上来。实测服务器→电脑约 1.5–3 MB/s，代码、文档秒级到分钟级；更大的数据建议给链接让 Claude 自己下载 |

## 环境事实

- 电脑：Windows + Docker Desktop（WSL2），Claude Code 跑在 Ubuntu 24.04 x86_64 容器里；容器 PID 1 是 mihomo 代理，**没有 systemd**。
- 服务器：甲骨文 美国 Phoenix，ARM（aarch64），Ubuntu 22.04，2 核 12G。
- 域名：`bykite.app`（2026-12-14 起），name.com 注册（GitHub 学生包免费一年，记得到期前续费或迁移），解析也在 name.com，主域名 A 记录直连 129.146.126.68，不走 CDN；证书由 Caddy 自动申请（Let's Encrypt）。原计划的 kite.aixiaoli.fun 不用了。
- 手机：iPhone。
- 容器只向宿主机发布了 1234（looklook 在用）和 8000（目前空闲）；`entrypoint.sh` 的 iptables 只放行这两个端口的回包。looklook 由 `entrypoint.sh` 里的 `looklook_autostart` 拉起。

## 调研带来的约束（见 docs/research/prior-art.md）

- agent 必须应答 `can_use_tool`：v2.1.302 起 `-p` 默认是手动审批模式，没人应答的工具调用会被拒绝；这个请求可以一直挂着，正好等手机处理。
- `-p` 不弹信任提示就会跑项目的 hooks 和 MCP，所以手机端只允许在配置的根目录下开会话。
- 对话记录 JSONL 官方说是内部格式、会变；只用来列历史会话，实时状态以 stream-json 事件为准，agent 自己存事件流。
- 额度：在会话里发 `/usage` 拿 `usage_report.rate_limits`（实验性）；上下文：`get_context_usage` 控制请求或 `/context`。agent 不读、不碰 OAuth 令牌。
- iPhone：输入栏按 `visualViewport` 定位；后台会断 WebSocket，`visibilitychange` 时重连，按序号补发漏掉的事件；推送订阅必须在点击里发起，每条推送都要显示。
- 第二版端到端加密参考 Ovis：Noise NK，扫码拿电脑公钥。
- 删除会话 / 项目（2026-12-13）：真删 `~/.claude/projects` 里的记录（加上同名附属目录、`file-history`、`session-env`），删前必须确认；“删项目”只删这个工作目录的全部会话记录（含 7 天前的），不碰项目文件夹和 `memory/`。正在干活、等你处理，或 2 分钟内被别的程序写过的会话拒绝删除，项目里有一个这样的就整个不删。

## 待定

见对话中的下一轮问题。
