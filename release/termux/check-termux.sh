#!/usr/bin/env bash
# Optional diagnostic for a fresh, throwaway GitHub Android emulator only.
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
OPENAI_API_KEY=offline-catalog-check bin/agentxcode.js --standalone models </dev/null > offline-catalog
grep -q '^openai/' offline-catalog
echo "Termux app user, native launcher, Rust backend and offline model catalog passed"
BASH
