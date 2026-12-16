#!/bin/bash
# 把官网（site/，纯静态）传到服务器 /var/www/kite-home，由 Caddy 在 home.bykite.app 提供。
# 用法：deploy/deploy-site.sh [ssh 主机名，默认 oracle]
set -euo pipefail
cd "$(dirname "$0")/.."
HOST="${1:-oracle}"
tar -C site -cz . | ssh "$HOST" 'rm -rf /tmp/kite-home && mkdir /tmp/kite-home && tar -C /tmp/kite-home -xz && sudo mkdir -p /var/www/kite-home && sudo rsync -a --delete /tmp/kite-home/ /var/www/kite-home/ && rm -rf /tmp/kite-home && ls /var/www/kite-home'
