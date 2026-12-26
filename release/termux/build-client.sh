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
linker="$bin/${target}29-clang"
test -x "$linker"
rustup toolchain install
rustup target add "$target"
# OpenTUI ships the static renderer under its Linux-musl asset name. Reuse
# its archive and verified ABI header, with the Android NDK providing libc.
OPENTUI_LIB_DIR=$(bun run script/opentui-native.ts --target "$cpu-unknown-linux-musl")
export OPENTUI_LIB_DIR
# Apply a narrowly scoped port of the locked terminal bindings to a private
# copy. Cargo verifies the upstream archive first, and the normal registry
# cache, workspace manifest and dependency graph stay untouched.
cargo fetch --locked --target "$target"
bindings="$RUNNER_TEMP/opentui"
cp -R "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/opentui-0.9.18 "$bindings"
sed -i '/^use libc::__errno_location as errno_location;/a #[cfg(target_os = "android")]\nuse libc::__errno as errno_location;' "$bindings/src/term/unix.rs"
sed -i -e 's/libc::getdtablesize()/libc::sysconf(libc::_SC_OPEN_MAX) as libc::c_int/' \
  -e '/fn slave_path/,$s/cfg(target_os = "linux")/cfg(any(target_os = "linux", target_os = "android"))/' "$bindings/src/pty/unix.rs"
rustc --edition=2024 --target "$target" --crate-type lib --emit=obj -C panic=abort -O \
  ../../release/termux/renderer.rs -o "$RUNNER_TEMP/renderer.o"
key=${target//-/_}
export "CARGO_TARGET_${key^^}_LINKER=$linker"
export "CARGO_TARGET_${key^^}_RUSTFLAGS=-C link-arg=$RUNNER_TEMP/renderer.o -C link-arg=-Wl,-z,max-page-size=16384 -C link-arg=-Wl,--error-limit=0,--wrap=memfd_create,--wrap=statx,--wrap=copy_file_range -C link-arg=-ldl"
export "CC_$key=$linker" "AR_$key=$bin/llvm-ar"
# Cargo's links override keeps the dependency source and lockfile intact.
config="$RUNNER_TEMP/android-$cpu.toml"
cat > "$config" <<TOML
paths = ["$bindings"]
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
"$bin/llvm-readelf" -lW "$exe" | grep -E 'TLS|interpreter'
"$bin/llvm-readelf" --version-info "$exe" | tail -25
node ../../release/compress.mjs "$exe" "agentxcode-$PLATFORM"
bun run script/notices.ts "$target" target/notices
cp ../../LICENSE target/notices/
cp -r "$OPENTUI_LIB_DIR/licenses" target/notices/
tar -C target/notices -czf "out/licenses-$PLATFORM.tar.gz" .
