#!/usr/bin/env bash
# Cross-compile the provider service against Android's own libc and resolver.
set -euo pipefail
cd "$(dirname "$0")/../../packages/cli-rs"
case "${PLATFORM:?missing platform}" in
  android-arm64) target=aarch64-linux-android ;;
  android-x64) target=x86_64-linux-android ;;
  *) echo "Unknown Android platform" >&2; exit 2 ;;
esac
bin="${ANDROID_NDK_HOME:?missing Android NDK}/toolchains/llvm/prebuilt/linux-x86_64/bin"
linker="$bin/${target}24-clang"
test -x "$linker"
key=${target//-/_}
export "CARGO_TARGET_${key^^}_LINKER=$linker"
export "CARGO_TARGET_${key^^}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384"
export "CC_$key=$linker" "AR_$key=$bin/llvm-ar"
rustup toolchain install
rustup target add "$target"
# No OpenTUI archive is required by this binary.
OPENTUI_LIB_DIR="$PWD/.opentui/unused" bun run cargo build --release --locked --target "$target" -p agentxcode-server --bin agentxcode-server
exe="target/$target/release/agentxcode-server"
"$bin/llvm-readelf" -h "$exe" | grep -E 'Type: +DYN'
"$bin/llvm-readelf" -lW "$exe" | awk '
  /Requesting program interpreter: \/system\/bin\/linker64/ { android = 1 }
  $1 == "LOAD" { loads++; if ($NF != "0x4000" && $NF != "0x10000") bad = 1 }
  END { exit (!android || !loads || bad) }'
node ../../release/compress.mjs "$exe" "agentxcode-server-$PLATFORM"
bun run script/notices.ts "$target" target/server-notices agentxcode-server
grep '^httpdate ' target/server-notices/THIRD-PARTY-NOTICES.txt
grep '^webpki-root-certs ' target/server-notices/THIRD-PARTY-NOTICES.txt
cp ../../LICENSE target/server-notices/
tar -C target/server-notices -czf "out/server-licenses-$PLATFORM.tar.gz" .
