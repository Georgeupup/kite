#!/bin/bash
# 打包 kitecode（Linux x86_64 / aarch64，musl 静态链接，任何发行版都能跑）和网页，连同 deploy/install.sh 传到服务器
# /var/www/kite-dl，由 Caddy 在 https://bykite.app/install.sh 和 /dl/ 提供。新电脑一条命令安装：
#   curl -fsSL https://bykite.app/install.sh | sh
# 本机需要：rustup 的 x86_64/aarch64-unknown-linux-musl 目标、musl-tools（musl-gcc）、clang（给 ring 交叉编译 C 代码）。
# 用法：deploy/release-agent.sh [ssh 主机名，默认 oracle]；只打包不上传：deploy/release-agent.sh --local
set -euo pipefail
cd "$(dirname "$0")/.."
HOST="${1:-oracle}"
export PATH="$HOME/.cargo/bin:$PATH"
export CC_x86_64_unknown_linux_musl=musl-gcc
export CC_aarch64_unknown_linux_musl=clang CFLAGS_aarch64_unknown_linux_musl=--target=aarch64-linux-musl
export CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld

OUT=target/dist
VER="$(sed -n 's/^version = "\(.*\)"/\1/p' agent/Cargo.toml | head -1)-$(date +%Y%m%d.%H%M)-$(git rev-parse --short HEAD)"
rm -rf "$OUT"
mkdir -p "$OUT"

# 网页单独打到 target/dist/web，不动 web/dist（本机正在跑的 agent 用它）
(cd web && { [ -d node_modules ] || npm ci; } && npx tsc --noEmit && npx vite build --logLevel warn --outDir "../$OUT/web" --emptyOutDir)

rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl >/dev/null 2>&1
for arch in x86_64 aarch64; do
	cargo build --release -p kitecode --target "$arch-unknown-linux-musl"
	pkg="$OUT/pkg-$arch/kitecode"
	mkdir -p "$pkg"
	cp "target/$arch-unknown-linux-musl/release/kitecode" "$pkg/"
	cp -r "$OUT/web" "$pkg/web"
	echo "$VER" >"$pkg/VERSION"
	tar -C "$OUT/pkg-$arch" --owner=0 --group=0 -czf "$OUT/kitecode-linux-$arch.tar.gz" kitecode
done
"$OUT/pkg-x86_64/kitecode/kitecode" --version
(cd "$OUT" && sha256sum kitecode-linux-*.tar.gz >SHA256SUMS)
mkdir -p "$OUT/site/dl"
cp deploy/install.sh "$OUT/site/install.sh"
cp "$OUT"/kitecode-linux-*.tar.gz "$OUT/SHA256SUMS" "$OUT/site/dl/"
echo "$VER" >"$OUT/site/dl/VERSION"
echo "打包好了：$VER → $OUT/site"
[ "$HOST" = --local ] && exit 0

# 整个目录换上去，安装包和 SHA256SUMS 不会对不上
tar -C "$OUT/site" -cz . | ssh "$HOST" 'set -e; rm -rf /tmp/kite-dl && mkdir /tmp/kite-dl && tar -C /tmp/kite-dl -xz
	sudo rm -rf /var/www/kite-dl.new /var/www/kite-dl.old
	sudo cp -r /tmp/kite-dl /var/www/kite-dl.new && sudo chown -R root:root /var/www/kite-dl.new && sudo chmod -R a+rX /var/www/kite-dl.new
	[ -d /var/www/kite-dl ] && sudo mv /var/www/kite-dl /var/www/kite-dl.old
	sudo mv /var/www/kite-dl.new /var/www/kite-dl && sudo rm -rf /var/www/kite-dl.old /tmp/kite-dl
	ls -la /var/www/kite-dl/dl'
echo "已发布：curl -fsSL https://bykite.app/install.sh | sh"
