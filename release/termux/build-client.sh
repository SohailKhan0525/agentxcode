#!/usr/bin/env bash
# Build the CLI for Android/Bionic. Termux can execute app-private binaries
# via Android's linker, which rejects non-PIE Linux binaries (e_type 2).
set -euo pipefail
cd "$(dirname "$0")/../../packages/cli-rs"
case "${PLATFORM:?missing platform}" in
  android-arm64) cpu=aarch64 ;;
  android-x64) cpu=x86_64 ;;
  *) echo "Unknown Android platform" >&2; exit 2 ;;
esac
target="$cpu-linux-android"
bin="${ANDROID_NDK_HOME:?missing Android NDK}/toolchains/llvm/prebuilt/linux-x86_64/bin"
linker="$bin/${target}28-clang"
test -x "$linker"
rustup toolchain install
rustup target add "$target"
# OpenTUI ships the static renderer under its Linux-musl asset name. Reuse
# its archive and verified ABI header, with the Android NDK providing libc.
OPENTUI_LIB_DIR=$(bun run script/opentui-native.ts --target "$cpu-unknown-linux-musl")
export OPENTUI_LIB_DIR
key=${target//-/_}
export "CARGO_TARGET_${key^^}_LINKER=$linker"
export "CARGO_TARGET_${key^^}_RUSTFLAGS=-C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,--error-limit=0"
export "CC_$key=$linker" "AR_$key=$bin/llvm-ar"
# Cargo's links override keeps the dependency source and lockfile intact.
config="$RUNNER_TEMP/android-$cpu.toml"
cat > "$config" <<TOML
[target.$target.opentui]
rustc-link-search = ["native=$OPENTUI_LIB_DIR"]
rustc-link-lib = ["static=opentui"]
lib_dir = "$OPENTUI_LIB_DIR"
static = "1"
TOML
bun run cargo build --config "$config" --release --locked --target "$target" -p opencode-cli --bin agentxcode
exe="target/$target/release/agentxcode"
"$bin/llvm-readelf" -h "$exe" | grep -E 'Type: +DYN'
"$bin/llvm-readelf" -lW "$exe" | awk '
  /Requesting program interpreter: \/system\/bin\/linker64/ { android = 1 }
  $1 == "LOAD" { loads++; if ($NF != "0x4000" && $NF != "0x10000") bad = 1 }
  END { exit (!android || !loads || bad) }'
"$bin/llvm-readelf" -dW "$exe" | grep NEEDED
node ../../release/compress.mjs "$exe" "agentxcode-$PLATFORM"
bun run script/notices.ts "$target" target/notices
cp ../../LICENSE target/notices/
cp -r "$OPENTUI_LIB_DIR/licenses" target/notices/
tar -C target/notices -czf "out/licenses-$PLATFORM.tar.gz" .
