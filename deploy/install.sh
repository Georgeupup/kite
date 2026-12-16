#!/bin/sh
# Kite 一键安装（Linux x86_64 / arm64）。由 deploy/release-agent.sh 传到服务器，Caddy 在 https://bykite.app/install.sh 提供。
#   安装或升级：curl -fsSL https://bykite.app/install.sh | sh
#   卸载：      curl -fsSL https://bykite.app/install.sh | sh -s -- --uninstall
# 不需要 root：程序装在 ~/.local/lib/kitecode，设置在 ~/.config/kite/agent.env，开机自启用 systemd 用户服务。
# 整个脚本包在 main 里，下载到一半断了也不会执行半截。

main() {
set -eu

BASE="${KITE_BASE:-https://bykite.app}"
APP="$HOME/.local/lib/kitecode"
BIN="$HOME/.local/bin"
CONF="${XDG_CONFIG_HOME:-$HOME/.config}/kite"
ENVF="$CONF/agent.env"
UNIT="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/kitecode.service"
DATA="$HOME/.local/share/kite"
PIDF="$DATA/agent.pid"

case "${1:-}" in
	--uninstall) uninstall; return ;;
	"") ;;
	*) die "不认识的参数：$1（只有 --uninstall）" ;;
esac

[ "$(uname -s)" = Linux ] || die "目前只支持 Linux"
case "$(uname -m)" in
	x86_64 | amd64) ARCH=x86_64 ;;
	aarch64 | arm64) ARCH=aarch64 ;;
	*) die "不支持这种 CPU：$(uname -m)（只有 x86_64 和 arm64）" ;;
esac
for c in tar sha256sum mktemp; do has "$c" || die "缺少命令 $c"; done

# 1. 下载、校验、装好
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
PKG="kitecode-linux-$ARCH.tar.gz"
say "下载 $PKG …"
fetch "$BASE/dl/$PKG" "$TMP/$PKG"
fetch "$BASE/dl/SHA256SUMS" "$TMP/SHA256SUMS"
(cd "$TMP" && grep "  $PKG\$" SHA256SUMS | sha256sum -c - >/dev/null 2>&1) || die "SHA-256 校验没通过，没有安装"
mkdir -p "$TMP/x"
tar -C "$TMP/x" -xzf "$TMP/$PKG"
[ -x "$TMP/x/kitecode/kitecode" ] || die "安装包内容不对"

stop_agent
drop_legacy
mkdir -p "$(dirname "$APP")" "$BIN" "$CONF" "$DATA"
rm -rf "$APP.old"
[ -d "$APP" ] && mv "$APP" "$APP.old"
mv "$TMP/x/kitecode" "$APP"
rm -rf "$APP.old"
ln -sf "$APP/kitecode" "$BIN/kitecode"
VER="$(cat "$APP/VERSION" 2>/dev/null || echo ?)"
say "已装到 $APP（版本 $VER）"

# 2. Claude Code
CLAUDE="$(command -v claude 2>/dev/null || true)"
for p in "$HOME/.local/bin/claude" "$HOME/.claude/local/claude"; do
	[ -z "$CLAUDE" ] && [ -x "$p" ] && CLAUDE="$p"
done
if [ -z "$CLAUDE" ]; then
	say ""
	say "⚠ 这台电脑还没装 Claude Code。Kite 靠它干活，请先装好并登录一次："
	say "    curl -fsSL https://claude.ai/install.sh | bash"
	say "    claude      # 按提示登录，然后退出"
	say ""
fi

# 3. 设置（已有就不动，升级不会覆盖你的修改）
if [ ! -f "$ENVF" ]; then
	PORT=8000
	while port_busy "$PORT" && [ "$PORT" -lt 8020 ]; do PORT=$((PORT + 1)); done
	P="$PATH"
	case ":$P:" in *":$BIN:"*) ;; *) P="$BIN:$P" ;; esac
	if [ -n "$CLAUDE" ]; then
		D="$(dirname "$CLAUDE")"
		case ":$P:" in *":$D:"*) ;; *) P="$D:$P" ;; esac
	fi
	cat >"$ENVF" <<EOF
# kitecode 的设置。改完重启：systemctl --user restart kitecode
# 只允许在这个目录下开会话
KITE_ROOT="$HOME"
# 本机网页（手机走 bykite.app，不需要对局域网开放；要开放就改成 0.0.0.0:端口，局域网访问需要令牌）
KITE_LISTEN="127.0.0.1:$PORT"
# claude 和它要用到的命令从这里找（安装时的 PATH）
PATH="$P"
EOF
	say "设置写在 $ENVF"
fi
# 代理：这台电脑要经代理上外网的话（公司网络、国内机器），把终端里的代理设置一并写进去。
# systemd 用户服务拿不到终端里的环境变量；Kite 连服务器、Claude Code 连 Anthropic 都要用它。已经写过就不动
if ! grep -qiE '^(https?|all|no)_proxy=' "$ENVF"; then
	PX=""
	for v in HTTPS_PROXY https_proxy HTTP_PROXY http_proxy ALL_PROXY all_proxy NO_PROXY no_proxy; do
		eval "val=\${$v:-}"
		[ -n "$val" ] && PX="$PX$v=\"$val\"
"
	done
	if [ -n "$PX" ]; then
		printf '# 代理（安装时从终端里带过来的；不用代理了就删掉这几行）\n%s' "$PX" >>"$ENVF"
		say "检测到终端里的代理设置，已写进 $ENVF"
	fi
fi
PORT="$(sed -n 's/^KITE_LISTEN=.*:\([0-9]*\)"\{0,1\}$/\1/p' "$ENVF" | tail -1)"

# 4. 登录 Kite 账号（每台电脑一次）
if [ ! -f "$DATA/relay.json" ]; then
	if (: </dev/tty) 2>/dev/null; then
		say ""
		say "用你的 Kite 账号登录，这台电脑就会出现在手机上："
		"$APP/kitecode" login </dev/tty || say "登录没成功，稍后运行 kitecode login 再试（agent 不用重启）"
	else
		say "没有终端可以输入密码：稍后运行 kitecode login 登录"
	fi
fi

# 5. 开机自启并启动
if systemd_ok; then
	mkdir -p "$(dirname "$UNIT")"
	cat >"$UNIT" <<EOF
[Unit]
Description=Kite（在手机上操控这台电脑的 Claude Code）

[Service]
EnvironmentFile=$ENVF
WorkingDirectory=$HOME
ExecStart=$APP/kitecode
Restart=always
RestartSec=5

[Install]
WantedBy=default.target
EOF
	systemctl --user daemon-reload
	systemctl --user enable --quiet kitecode
	systemctl --user restart kitecode
	# 不登录桌面、注销以后也继续跑
	if [ "$(loginctl show-user "$(id -un)" -p Linger --value 2>/dev/null)" != yes ]; then
		loginctl --no-ask-password enable-linger "$(id -un)" 2>/dev/null ||
			say "提示：要开机后不登录也能用，运行一次 sudo loginctl enable-linger $(id -un)"
	fi
	sleep 2
	systemctl --user is-active --quiet kitecode || die "kitecode 没跑起来，看看日志：journalctl --user -u kitecode -e"
	LOGS="journalctl --user -u kitecode -f"
else
	start_bg
	LOGS="tail -f $DATA/agent.log"
	say "提示：这台电脑没有 systemd 用户服务，重启电脑后要再运行一次这条安装命令（或 kitecode）"
fi

say ""
say "✓ Kite 装好了"
if [ -f "$DATA/relay.json" ]; then
	say "  手机打开 https://bykite.app ，登录同一个账号就能看到这台电脑"
fi
say "  本机网页：http://localhost:$PORT"
say "  日志：$LOGS"
say "  升级：再运行一次安装命令；卸载：curl -fsSL $BASE/install.sh | sh -s -- --uninstall"
case ":$PATH:" in *":$BIN:"*) ;; *) say "  （$BIN 不在 PATH 里，kitecode 命令要写全路径 $BIN/kitecode）" ;; esac
}

say() { printf '%s\n' "$*"; }
die() {
	printf '错误：%s\n' "$*" >&2
	exit 1
}
has() { command -v "$1" >/dev/null 2>&1; }

fetch() {
	if has curl; then
		curl -fsSL --retry 3 -o "$2" "$1" || die "下载失败：$1"
	elif has wget; then
		wget -qO "$2" "$1" || die "下载失败：$1"
	else
		die "需要 curl 或 wget"
	fi
}

port_busy() { has ss && ss -ltnH "sport = :$1" 2>/dev/null | grep -q .; }

systemd_ok() { has systemctl && systemctl --user show-environment >/dev/null 2>&1; }

# 没有 systemd 时在后台跑，进程号记在 agent.pid
start_bg() {
	nohup sh -c 'set -a; . "$1"; set +a; exec "$2"' sh "$ENVF" "$APP/kitecode" >>"$DATA/agent.log" 2>&1 </dev/null &
	echo $! >"$PIDF"
	sleep 2
	kill -0 "$(cat "$PIDF")" 2>/dev/null || die "kitecode 没跑起来，看看日志：$DATA/agent.log"
}

stop_agent() {
	if systemd_ok && [ -f "$UNIT" ]; then
		systemctl --user stop kitecode 2>/dev/null || true
	fi
	if [ -f "$PIDF" ]; then
		kill "$(cat "$PIDF")" 2>/dev/null || true
		rm -f "$PIDF"
	fi
}

# 旧名字 kite-agent 装的（2026-12-16 改名 kitecode 之前）：停掉、去掉自启，删程序和命令，设置和数据不动
drop_legacy() {
	OLD_UNIT="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/kite-agent.service"
	if [ -f "$OLD_UNIT" ]; then
		if systemd_ok; then
			systemctl --user disable --now kite-agent >/dev/null 2>&1 || true
		fi
		rm -f "$OLD_UNIT"
		systemd_ok && systemctl --user daemon-reload || true
	fi
	[ -L "$BIN/kite-agent" ] && rm -f "$BIN/kite-agent"
	rm -rf "$HOME/.local/lib/kite-agent"
}

uninstall() {
	for exe in "$APP/kitecode" "$HOME/.local/lib/kite-agent/kite-agent"; do
		if [ -f "$DATA/relay.json" ] && [ -x "$exe" ]; then
			"$exe" logout || true
			break
		fi
	done
	stop_agent
	drop_legacy
	if systemd_ok && [ -f "$UNIT" ]; then
		systemctl --user disable kitecode >/dev/null 2>&1 || true
		rm -f "$UNIT"
		systemctl --user daemon-reload
	fi
	rm -f "$UNIT"
	[ -L "$BIN/kitecode" ] && rm -f "$BIN/kitecode"
	rm -rf "$APP"
	say "✓ 已卸载"
	say "  留下了设置 $CONF 和数据 $DATA（会话记录在 Claude Code 自己那里），不要了可以手动删"
}

main "$@"
