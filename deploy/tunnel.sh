#!/bin/bash
# 把本机 kite-agent 的公网入口（127.0.0.1:8001，一律要令牌）通过 ssh 反向隧道挂到服务器的 127.0.0.1:18000，
# 服务器上 Caddy 做 HTTPS 后转给它。断线 5 秒后自动重连。
# 用法：setsid deploy/tunnel.sh >> /tmp/kite-tunnel.log 2>&1 < /dev/null &
HOST="${KITE_TUNNEL_HOST:-oracle}"            # ~/.ssh/config 里的主机名
LOCAL="${KITE_TUNNEL_LOCAL:-127.0.0.1:8001}"
REMOTE="${KITE_TUNNEL_REMOTE:-127.0.0.1:18000}"
while true; do
  echo "$(date '+%F %T') 连接 $HOST"
  ssh -N -o BatchMode=yes -o ExitOnForwardFailure=yes -o ServerAliveInterval=15 -o ServerAliveCountMax=3 \
      -R "$REMOTE:$LOCAL" "$HOST"
  echo "$(date '+%F %T') 断开（$?），5 秒后重连"
  sleep 5
done
