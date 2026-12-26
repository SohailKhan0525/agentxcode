#!/usr/bin/env bash
# Run only on a fresh, throwaway GitHub Android emulator.
# The required interactive, model and streaming checks run in smoke.py first.
set -euo pipefail
test "${GITHUB_ACTIONS:-}" = true
export ANDROID_SERIAL
ANDROID_SERIAL=$(adb get-serialno)
[[ "$ANDROID_SERIAL" =~ ^emulator-[0-9]+$ ]]
test "$(adb shell -T getprop ro.kernel.qemu)" = 1
test -z "$(adb shell -T pm path com.termux)"
assets=${1:?path to unpacked emulator pair}
apk="$RUNNER_TEMP/termux.apk"
curl --fail --location --retry 2 --max-time 90 --proto '=https' \
  'https://github.com/termux/termux-app/releases/download/v0.118.3/termux-app_v0.118.3%2Bgithub-debug_x86_64.apk' -o "$apk"
echo "3550e61f4d9eb49b712fd1bd9519dc37085a4d8eb597c57a340f0a64859b7144  $apk" | sha256sum --check -
adb install -g "$apk"
adb shell -T am start -W -n com.termux/com.termux.app.TermuxActivity

# Use Android's debug-build interface to run with Termux's UID and filesystem.
app() {
  adb shell -T "run-as com.termux /system/bin/sh -c '$1'"
}
for attempt in {1..60}; do
  if app 'test -x files/usr/bin/bash'; then break; fi
  sleep 1
done
app 'test -x files/usr/bin/bash && mkdir -p files/home/agentxcode-check/bin files/home/agentxcode-check/native'
for file in agentxcode agentxcode-server opencode.version; do
  app "cat > files/home/agentxcode-check/native/$file" < "$assets/$file"
done
app 'cd files/home/agentxcode-check && chmod 700 native native/agentxcode native/agentxcode-server && ln -s ../native/agentxcode bin/agentxcode.js'
app 'exec /data/data/com.termux/files/usr/bin/bash --noprofile --norc -s' <<'BASH'
set -euo pipefail
export PREFIX=/data/data/com.termux/files/usr
export HOME=/data/data/com.termux/files/home/agentxcode-check
export PATH="$PREFIX/bin:/system/bin" TMPDIR="$PREFIX/tmp" TERM=xterm-256color
if [[ -f "$PREFIX/lib/libtermux-exec.so" ]]; then export LD_PRELOAD="$PREFIX/lib/libtermux-exec.so"; fi
cd "$HOME"
test "$(bin/agentxcode.js --version)" = "agentxcode v$(cat native/opencode.version)"
AGENTXCODE_CONFIG_CONTENT='{"providers":{"localtest":{"name":"Offline test","settings":{"baseURL":"http://127.0.0.1:4321/v1"},"models":{"sample":{}}}}}' bin/agentxcode.js --standalone models </dev/null > offline-catalog
grep -q '^localtest/sample$' offline-catalog
echo "Termux app user, native launcher, Rust backend and offline model catalog passed"
BASH

# Independent of the native checks above. Only APT needs network
# access. Keep its normal Termux sources, archive signatures and TLS checks.
echo "Preparing the Termux npm diagnostic"
timeout --kill-after=10s 360s adb shell -T 'run-as com.termux /data/data/com.termux/files/usr/bin/bash --noprofile --norc -s' <<'BASH'
set -euo pipefail
export PREFIX=/data/data/com.termux/files/usr
export HOME=/data/data/com.termux/files/home/agentxcode-check
export PATH="$PREFIX/bin:/system/bin" TMPDIR="$PREFIX/tmp" TERM=xterm-256color
export DEBIAN_FRONTEND=noninteractive
if [[ -f "$PREFIX/lib/libtermux-exec.so" ]]; then export LD_PRELOAD="$PREFIX/lib/libtermux-exec.so"; fi
cd "$HOME"
opts=(-o Acquire::Retries=1 -o Acquire::https::Timeout=20 -o Acquire::http::Timeout=20)
apt-get "${opts[@]}" -o APT::Update::Error-Mode=any update </dev/null
# The bootstrap can predate the OpenSSL ABI that Node needs. Keep the
# Termux libraries in sync before running any freshly installed software.
apt-get "${opts[@]}" -o Dpkg::Options::=--force-confold install -y --no-install-recommends openssl libc++ zlib diffutils nodejs-lts npm </dev/null
node --version
node "$PREFIX/bin/npm" --version
BASH

# Use the release tarball during publication. Independent Android builds
# instead assemble a one-platform draft from the same installer sources.
stage=$(mktemp -d "$RUNNER_TEMP/termux-npm.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
assets=$(realpath "$assets")
if [[ -n "${2:-}" ]]; then
  cp "$2" "$stage/candidate.tgz"
else
  cp -R release/npm/{package.json,README.md,LICENSE,bin,script} "$stage/"
  (
    cd "$stage"
    node script/manifest.mjs "$assets" android-x64
    npm pack --offline --silent --ignore-scripts=false
    mv agent-qofeno-agentx-cli-*.tgz candidate.tgz
  )
fi
app 'mkdir -p files/home/agentxcode-check/npm-test/assets'
app 'cat > files/home/agentxcode-check/npm-test/candidate.tgz' < "$stage/candidate.tgz"
for file in agentxcode-android-x64.br agentxcode-server-android-x64.br; do
  app "cat > files/home/agentxcode-check/npm-test/assets/$file" < "$assets/$file"
done

echo "Installing the Android package offline with Termux npm"
timeout --kill-after=10s 90s adb shell -T 'run-as com.termux /data/data/com.termux/files/usr/bin/bash --noprofile --norc -s' <<'BASH'
set -euo pipefail
export PREFIX=/data/data/com.termux/files/usr
export HOME=/data/data/com.termux/files/home/agentxcode-check/npm-test
export PATH="$PREFIX/bin:/system/bin" TMPDIR="$PREFIX/tmp" TERM=xterm-256color
if [[ -f "$PREFIX/lib/libtermux-exec.so" ]]; then export LD_PRELOAD="$PREFIX/lib/libtermux-exec.so"; fi
cd "$HOME"
test "$(node -p 'process.platform + "-" + process.arch')" = android-x64
# Restrict lifecycle approval to the local tarball in this empty project.
printf '%s\n' '{"private":true,"allowScripts":{"file:candidate.tgz":true}}' > package.json
AGENTXCODE_ASSET_DIR="$HOME/assets" node "$PREFIX/bin/npm" install --offline --no-audit --no-fund --ignore-scripts=false \
  --foreground-scripts --script-shell="$PREFIX/bin/bash" ./candidate.tgz </dev/null
native=node_modules/@agent-qofeno/agentx-cli/native
for file in agentxcode agentxcode-server opencode.version; do
  cmp "../native/$file" "$native/$file"
done
cli=node_modules/.bin/agentxcode
real_client=$(realpath "$cli")
test "$real_client" = "$(realpath "$native/agentxcode")"
expected="agentxcode v$(cat ../native/opencode.version)"
check_cli() {
  local version sessions
  version=$("$@" --version </dev/null)
  test "$version" = "$expected"
  "$@" service stop </dev/null
  "$@" doctor --json </dev/null | node -e '
    try {
      const report = JSON.parse(require("node:fs").readFileSync(0, "utf8"))
      if (!report.checks.some(check => check.id === "api_keys")) process.exit(1)
    } catch { process.exit(1) }
  '
  sessions=$("$@" --standalone session list --format json </dev/null)
  test "$sessions" = '[]'
}
check_cli "$cli"
# Some Termux installations invoke the Android linker explicitly. In this
# mode /proc/self/exe points to the linker and the server is outside PATH.
check_cli /system/bin/linker64 "$real_client"
echo "Termux npm offline install, binary comparison, native and linker64 launch, doctor and session listing passed"
BASH
