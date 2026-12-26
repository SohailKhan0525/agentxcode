#!/usr/bin/env bash
set -euo pipefail
target=${1:?Supply the Cargo target}
version=$(node -p 'require("./package.json").version')
remote=$(adb shell -T 'mktemp -d /data/local/tmp/agentxcode.XXXXXXXX' | tr -d '\r')
[[ "$remote" =~ ^/data/local/tmp/agentxcode\.[a-zA-Z0-9]+$ ]]
trap 'adb shell -T "rm -rf $remote"' EXIT
adb push "target/$target/release/agentxcode" "$remote/agentxcode"
adb push "$(cat "target/$target/test-path")" "$remote/rust-tests"
adb shell -T "cd $remote && chmod 755 agentxcode rust-tests"
adb shell -T "cd $remote && export TMPDIR=$remote HOME=$remote && ./rust-tests --test-threads=1"
adb shell -T "cd $remote && export TMPDIR=$remote HOME=$remote && sh -s" <<EOF
set -e
test "\$(./agentxcode --version)" = "$version"
./agentxcode doctor --json
./agentxcode models openai mini | grep OPENAI_API_KEY
./agentxcode providers | grep GEMINI_API_KEY
./agentxcode memory set device android
test "\$(./agentxcode memory get device)" = android
echo "fn hello() {}" > demo.rs
./agentxcode run "/grep hello" | grep "demo.rs:1"
./agentxcode outline demo.rs | grep hello
EOF
