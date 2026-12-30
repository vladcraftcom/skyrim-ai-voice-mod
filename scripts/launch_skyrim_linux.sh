#!/usr/bin/env bash
set -euo pipefail
REPO="$(cd "$(dirname "$0")/.." && pwd)"
cd "$REPO"
set -a
[ -f .env ] && source .env
set +a
export SKYRIM_AI_LANGUAGE="${SKYRIM_AI_LANGUAGE:-ru}"
if ! pgrep -f "core/target/release/sidecar" >/dev/null 2>&1; then
  nohup ./core/target/release/sidecar > /tmp/skyrim_sidecar.log 2>&1 < /dev/null &
  sleep 2
fi
XAUTH=$(ps aux | grep -oE '/run/user/1000/\.mutter-Xwaylandauth\.[^ ]+' | head -n1 || true)
export DISPLAY="${DISPLAY:-:0}"
[ -n "$XAUTH" ] && export XAUTHORITY="$XAUTH"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/1000}"
/usr/bin/steam "steam://rungameid/489830" >/tmp/steam_rungame.log 2>&1 &
echo "Sidecar PID: $(pgrep -f core/target/release/sidecar | head -n1) | Launched Skyrim SE (SKSE64) via Steam"
