<p align="center">
  <img src="web/public/icon.svg" width="112" alt="Kite">
</p>

<h1 align="center">Kite · 风筝</h1>

<p align="center">
  <b>电脑上的 Claude Code 在飞，线在你手里。</b><br>
  用手机或任意浏览器看进度、回消息、批准操作——人不在电脑前，事照样办。
</p>

<p align="center">
  <img alt="Rust" src="https://img.shields.io/badge/backend-Rust-B7410E?logo=rust&logoColor=white">
  <img alt="React" src="https://img.shields.io/badge/web-React%20PWA-149ECA?logo=react&logoColor=white">
  <img alt="Platform" src="https://img.shields.io/badge/Linux-x86__64%20%7C%20arm64-333?logo=linux&logoColor=white">
  <img alt="Claude Code" src="https://img.shields.io/badge/for-Claude%20Code-D97757">
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-34C759"></a>
</p>

<p align="center">
  <a href="#-快速开始">快速开始</a> ·
  <a href="#-它能做什么">功能</a> ·
  <a href="#-工作原理">工作原理</a> ·
  <a href="docs/guide.md">完整手册</a> ·
  <a href="docs/decisions.md">设计决定</a>
</p>

---

## ✨ 它能做什么

<table>
<tr>
<td width="50%" valign="top">

**📥 待处理收件箱**<br>
哪个会话在等你、哪个正在干活，一眼看到。

**✅ 一点就批准**<br>
允许、拒绝、回答 Claude 的提问，哪台设备都能批。

**💬 聊天、发图、传文件**<br>
截图直接贴；附件和整个文件夹都能传（单个 1 GB，`.zip` 自动解压）。会话和终端里的 `claude --resume` 互通。

</td>
<td width="50%" valign="top">

**📊 额度与上下文**<br>
5 小时额度用了多少、什么时候重置，上下文还剩多少。

**🔁 多账号轮换**<br>
额度用完，换个 Claude 账号接着同一个会话聊。

**⏰ 定时开窗**<br>
按上班时间提前开启 5 小时额度窗口。

</td>
</tr>
<tr>
<td valign="top">

**👥 共享给朋友**<br>
一份订阅，每人一间屋：每个朋友一个独立的 Linux 用户和文件夹，会话互不可见，主人也看不到。

</td>
<td valign="top">

**🖥️ 一个账号，多台电脑**<br>
每台电脑装一次、登录同一个账号，手机上一点切换。电脑主动连出去，不用开端口。

</td>
</tr>
</table>

界面走苹果式简约风格，支持深色模式；在 iPhone 上“添加到主屏幕”就是一个 App。
回复里的 Markdown、代码高亮、表格和 KaTeX 公式都能正常显示。

## 🚀 快速开始

**在电脑上**（Linux / WSL / Docker 都行，需要先装好并登录 Claude Code）：

```bash
curl -fsSL https://bykite.app/install.sh | sh
```

不需要 root。脚本会下载对应架构的静态程序并校验 SHA-256，提示你用 Kite 账号登录，再装成开机自启的用户服务。升级也用同一条命令。

**在手机上**：Safari 打开 <https://bykite.app>，登录同一个账号 → 分享 → “添加到主屏幕”。点铅笔图标选个文件夹，开始聊。

> Kite 账号是邀请制的。卸载：`curl -fsSL https://bykite.app/install.sh | sh -s -- --uninstall`

<details>
<summary><b>从源码构建</b></summary>

```bash
cd web && npm ci && npm run build && cd ..   # 网页 → web/dist
cargo build --release                        # → target/release/kitecode
./target/release/kitecode                    # 本机网页 http://localhost:8000
```

开发网页：`kitecode` 跑着的时候在 `web/` 里 `npm run dev`，打开 <http://localhost:5173>。

常用参数（也可以用环境变量）：

| 参数 | 环境变量 | 默认 |
|---|---|---|
| `--listen` | `KITE_LISTEN` | `0.0.0.0:8000` |
| `--root` | `KITE_ROOT` | `/workspace` |
| `--model` | `KITE_MODEL` | claude 自己的默认 |
| `--idle-mins` | `KITE_IDLE_MINS` | `30`（空闲多久关掉 claude 进程，再发消息自动接上） |

</details>

## 🧭 工作原理

```mermaid
flowchart LR
    phone["📱 手机 / 浏览器"] -- HTTPS --> caddy["Caddy"]
    caddy --> relay["kite-relay<br/>账号 · 多路复用 · 缓存"]
    agent["kitecode<br/>（你的电脑）"] == "wss，电脑主动连出" ==> relay
    local["💻 本机浏览器"] -- "WebSocket :8000" --> agent
    agent -- "stream-json" --> claude["claude -p<br/>每个会话一个进程"]
```

- **kitecode**（Rust，电脑上）：每个会话起一个 `claude -p --input-format stream-json` 进程，应答它的审批请求，空闲 30 分钟自动回收、再发消息时 `--resume`。
- **kite-relay**（Rust，服务器上）：管账号和登录，把浏览器的请求经一条 WebSocket 多路复用转给电脑。网页文件仍由电脑提供，版本永远和 agent 一致。
- **web**（React PWA）：手机、平板、电脑同一套界面，多设备实时同步，断线后按序号补上漏掉的消息。

安全上：密码用 Argon2id，会话和设备令牌只存哈希，登录失败限速锁定；电脑端不存密码，只存可在网页上吊销的设备令牌。

## 📁 目录

| 位置 | 内容 |
|---|---|
| [`agent/`](agent) | kitecode：会话中枢、claude 子进程、历史记录、额度、上传、朋友隔离 |
| [`relay/`](relay) | kite-relay：账号、文件缓存、网页接口、电脑连接的多路复用 |
| [`web/`](web) | React 网页 / PWA |
| [`site/`](site) | 介绍页 |
| [`deploy/`](deploy) | 安装脚本、发布脚本、Caddy 和 systemd 配置 |
| [`docs/`](docs) | [完整手册](docs/guide.md)、[设计决定](docs/decisions.md)、前期调研 |

## 🧪 测试

```bash
cargo test            # agent 和 relay
cd web && npm test    # 网页
```

---

<p align="center"><sub><a href="LICENSE">MIT License</a> · Kite 是个人项目，与 Anthropic 无关。Claude 和 Claude Code 是 Anthropic 的商标。</sub></p>
