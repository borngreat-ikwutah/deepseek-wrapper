#!/usr/bin/env bash
# Minimal stand-in for `dsh web`, used by scripts/smoke-test.sh.
# Serves a tiny page on the requested loopback port and spawns a grandchild so
# the wrapper's process-group cleanup can be verified.
set -euo pipefail

host="127.0.0.1"
port=""

while [[ $# -gt 0 ]]; do
  case "$1" in
    web) shift ;;
    --host) host="$2"; shift 2 ;;
    --port) port="$2"; shift 2 ;;
    *) shift ;;
  esac
done

if [[ -z "$port" ]]; then
  echo "mock-dsh: missing --port" >&2
  exit 2
fi

root="$(mktemp -d)"
cat > "$root/index.html" <<'HTML'
<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Mock Harness</title></head>
<body><h1>Mock DeepSeek Harness</h1></body></html>
HTML

[[ -n "${MOCK_DSH_PORT_FILE:-}" ]] && echo "$port" > "$MOCK_DSH_PORT_FILE"
[[ -n "${MOCK_DSH_PID_FILE:-}" ]] && echo "$$" > "$MOCK_DSH_PID_FILE"

# Grandchild in the same process group; must die with the wrapper.
sleep 3000 &
[[ -n "${MOCK_DSH_CHILD_FILE:-}" ]] && echo "$!" > "$MOCK_DSH_CHILD_FILE"

exec python3 -m http.server "$port" --bind "$host" --directory "$root"
