#!/usr/bin/env bash
# Cross-compile on Linux with the Android NDK. API 24 is Android 7.0.
set -euo pipefail
target=${1:?Supply the Cargo target}
case "$target" in
  aarch64-linux-android|armv7-linux-androideabi|x86_64-linux-android|i686-linux-android) ;;
  *) echo "Unsupported Android target: $target" >&2; exit 2 ;;
esac

bin="${ANDROID_NDK_HOME:?Set ANDROID_NDK_HOME}/toolchains/llvm/prebuilt/linux-x86_64/bin"
# LLVM spells the ARMv7-A target armv7a. Rust uses armv7 for its target.
clang_target=${target/armv7-/armv7a-}
linker="$bin/${clang_target}24-clang"
if [[ ! -x "$linker" ]]; then
  echo "Missing Android NDK linker: $linker" >&2
  exit 1
fi
key=${target^^}
export "CARGO_TARGET_${key//-/_}_LINKER=$linker"
# Native TLS dependencies must use the NDK compiler for this ABI.
export "CC_${target//-/_}=$linker" "AR_${target//-/_}=$bin/llvm-ar"
export RUSTFLAGS="-C link-arg=-Wl,-z,max-page-size=16384"
rustup target add "$target"
cargo build --locked --release --target "$target"
node scripts/stage.mjs --target "$target"
binary="target/$target/release/agentxcode"
"$bin/llvm-readelf" -h "$binary"
"$bin/llvm-readelf" -lW "$binary" | awk '
  /Requesting program interpreter: \/system\/bin\/linker/ { android = 1 }
  $1 == "LOAD" { loads++; if ($NF != "0x4000" && $NF != "0x10000") bad = 1 }
  END { exit (!android || !loads || bad) }'

if [[ "${2:-}" == --tests ]]; then
  cargo test --locked --target "$target" --no-run --message-format=json |
    jq -r 'select(.profile.test == true and .executable != null) | .executable' > "target/$target/test-path"
  test -x "$(cat "target/$target/test-path")"
fi
