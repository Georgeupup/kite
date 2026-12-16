#!/bin/bash
# 在本机（x86_64）交叉编译服务器（甲骨文 ARM）用的 kite-relay，静态链接，传上去重启服务。
# 用法：deploy/build-relay.sh [ssh 主机名，默认 oracle]
set -euo pipefail
cd "$(dirname "$0")/.."
HOST="${1:-oracle}"
rustup target add aarch64-unknown-linux-musl >/dev/null
CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build --release -p kite-relay --target aarch64-unknown-linux-musl
scp target/aarch64-unknown-linux-musl/release/kite-relay "$HOST":/tmp/kite-relay
ssh "$HOST" 'sudo install -m 755 /tmp/kite-relay /usr/local/bin/kite-relay && rm /tmp/kite-relay && sudo systemctl restart kite-relay && systemctl is-active kite-relay'
