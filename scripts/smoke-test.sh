#!/usr/bin/env bash
# End-to-end check for the wrapper using scripts/mock-dsh.sh:
#   1. the server binds to loopback and serves the page,
#   2. the server and its grandchild are reaped when the app exits.
#
# Requires a graphical session (DISPLAY or WAYLAND_DISPLAY) because it launches
# the real Tauri window. Under CI, wrap with `xvfb-run -a npm run smoke`.
set -euo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

bin="$repo_root/src-tauri/target/release/deepseek-wrapper"
if [[ ! -x "$bin" ]]; then
  echo "Building release binary first…"
  cargo build --release --manifest-path src-tauri/Cargo.toml
fi

if [[ -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]]; then
  echo "FAIL: no DISPLAY/WAYLAND_DISPLAY; run under xvfb-run or a desktop session." >&2
  exit 1
fi

tmp="$(mktemp -d)"
port_file="$tmp/port"
pid_file="$tmp/pid"
child_file="$tmp/child"

env \
  DSH_BIN="$repo_root/scripts/mock-dsh.sh" \
  MOCK_DSH_PORT_FILE="$port_file" \
  MOCK_DSH_PID_FILE="$pid_file" \
  MOCK_DSH_CHILD_FILE="$child_file" \
  setsid "$bin" &
app_pid=$!

cleanup() {
  kill -TERM -- "-$app_pid" 2>/dev/null || kill -TERM "$app_pid" 2>/dev/null || true
  wait "$app_pid" 2>/dev/null || true
}
trap cleanup EXIT

for _ in $(seq 1 120); do
  [[ -f "$port_file" ]] && break
  sleep 0.5
done
if [[ ! -f "$port_file" ]]; then
  echo "FAIL: mock server never started (see /tmp/deepseek-harness.log)" >&2
  exit 1
fi

port="$(cat "$port_file")"

body=""
for _ in $(seq 1 60); do
  body="$(curl -fsS "http://127.0.0.1:$port/" 2>/dev/null || true)"
  [[ -n "$body" ]] && break
  sleep 0.5
done
if ! grep -q "Mock DeepSeek Harness" <<<"$body"; then
  echo "FAIL: mock server not serving on 127.0.0.1:$port" >&2
  exit 1
fi
echo "OK: server is serving on loopback port $port"

server_pid="$(cat "$pid_file")"
child_pid="$(cat "$child_file")"

# Terminate the whole session group; the app's SIGTERM handler should reap dsh.
kill -TERM -- "-$app_pid" 2>/dev/null || true
wait "$app_pid" 2>/dev/null || true
trap - EXIT

sleep 2

if kill -0 "$server_pid" 2>/dev/null; then
  echo "FAIL: dsh server survived app exit (pid $server_pid)" >&2
  exit 1
fi
if kill -0 "$child_pid" 2>/dev/null; then
  echo "FAIL: dsh grandchild survived app exit (pid $child_pid)" >&2
  exit 1
fi

echo "PASS: loopback UI served and full process tree reaped"
