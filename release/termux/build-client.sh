#!/usr/bin/env bash
# OpenTUI supplies static Linux archives for these CPUs. Link without a Linux
# loader or glibc. The separate Android NDK server handles provider DNS and TLS.
set -euo pipefail
cd "$(dirname "$0")/../../packages/cli-rs"
case "$(uname -m):${PLATFORM:?missing platform}" in
  aarch64:android-arm64|x86_64:android-x64) target="$(uname -m)-unknown-linux-musl" ;;
  *) echo "Build this Termux client on a Linux runner of its own architecture." >&2; exit 2 ;;
esac
rustup toolchain install
rustup target add "$target"
OPENTUI_LIB_DIR=$(bun run script/opentui-native.ts --target "$target")
export OPENTUI_LIB_DIR
key=${target//-/_}
export "CC_$key=musl-gcc"
export "CARGO_TARGET_${key^^}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"
bun run cargo build --release --locked --target "$target" -p opencode-cli --bin agentxcode
exe="target/$target/release/agentxcode"
# Termux cannot provide a glibc/musl loader, including on 16 KiB page devices.
readelf -lW "$exe" | awk '
  $1 == "INTERP" { bad = 1 }
  $1 == "LOAD" { loads++; if ($NF != "0x4000" && $NF != "0x10000") bad = 1 }
  END { exit (!loads || bad) }'
readelf -dW "$exe" | awk '/NEEDED/ { exit 1 }'
"$exe" --version | grep -F "agentxcode v$OPENCODE_VERSION"
"$exe" --help > target/help.txt
grep -i agentxcode target/help.txt
node ../../release/compress.mjs "$exe" "agentxcode-$PLATFORM"
bun run script/notices.ts "$target" target/notices
cp ../../LICENSE target/notices/
cp -r "$OPENTUI_LIB_DIR/licenses" target/notices/
cp /usr/share/doc/musl/copyright target/notices/licenses/musl.txt
tar -C target/notices -czf "out/licenses-$PLATFORM.tar.gz" .
