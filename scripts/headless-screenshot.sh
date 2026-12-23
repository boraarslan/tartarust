#!/usr/bin/env bash
# headless-screenshot.sh <binary> [args...]
#
# Runs <binary> in a headless `cage` compositor, saves a screenshot with `grim` and stops
# it. During development this is the only way to run the UI: started directly, it opens a
# window on the user's screen.
#
#   HEADLESS_OUTPUT        PNG path (default: ./screenshots/ui.png)
#   SETTLE_SECS            wait before the screenshot (default: 3)
#   CAGE_TIMEOUT           hard kill after this many seconds (default: 30)
#   TARTARUST_UI_SAMPLE_DATA  0 to connect to the daemon at TARTARUST_SOCKET (default: 1)
#   HEADLESS_WLR_RENDERER  gles2 (default) or vulkan; pixman has no dmabuf, which GPUI
#                          needs to present
set -euo pipefail

BINARY="${1:?Usage: $0 <binary> [args...]}"
shift
BINARY_ARGS=("$@")

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUTPUT_PNG="${HEADLESS_OUTPUT:-$REPO_ROOT/screenshots/ui.png}"
SETTLE_SECS="${SETTLE_SECS:-3}"
CAGE_TIMEOUT="${CAGE_TIMEOUT:-30}"

mkdir -p "$(dirname "$OUTPUT_PNG")"

export WLR_BACKENDS=headless
export WLR_HEADLESS_OUTPUTS=1
export WLR_RENDERER="${HEADLESS_WLR_RENDERER:-gles2}"
export WLR_RENDERER_ALLOW_SOFTWARE=1
export LIBSEAT_BACKEND="${LIBSEAT_BACKEND:-noop}"

# cage sets its own for its children. Without this they could briefly see the live session.
unset WAYLAND_DISPLAY || true

# libwayland insists on mode 0700.
RUNTIME_DIR="${XDG_RUNTIME_DIR:-}"
CLEAN_RUNTIME=0
if [ -z "$RUNTIME_DIR" ] || [ "$RUNTIME_DIR" = "/tmp" ]; then
    RUNTIME_DIR="$(mktemp -d)"
    chmod 700 "$RUNTIME_DIR"
    CLEAN_RUNTIME=1
fi
export XDG_RUNTIME_DIR="$RUNTIME_DIR"
export XDG_SESSION_TYPE=wayland

# A daemon started by the UI would grab the real keypad while the user types.
export TARTARUST_UI_NO_AUTOSTART=1
export TARTARUST_UI_NO_DESKTOP_INSTALL=1
export TARTARUST_UI_SAMPLE_DATA="${TARTARUST_UI_SAMPLE_DATA:-1}"

export GDK_BACKEND=wayland
export WEBKIT_DISABLE_COMPOSITING_MODE=1
export WEBKIT_DISABLE_DMABUF_RENDERER=1
export WEBKIT_DISABLE_SANDBOX=1
export LIBGL_ALWAYS_SOFTWARE=1

cleanup() {
    [ "$CLEAN_RUNTIME" = "1" ] && rm -rf "$RUNTIME_DIR" 2>/dev/null || true
}
trap cleanup EXIT

INNER_SCRIPT="$(cat <<'INNER'
set -eu
cleanup() { kill "$(jobs -p)" 2>/dev/null || true; }
trap cleanup EXIT INT TERM

APP_BIN="$1"; shift
OUTPUT_FILE="$1"; shift
SETTLE="$1"; shift

"$APP_BIN" "$@" &
APP_PID=$!

sleep "$SETTLE"
# A capture before the first frame is solid black, which compresses to a few KB.
for attempt in 1 2 3 4 5; do
    grim "$OUTPUT_FILE"
    size=$(stat -c%s "$OUTPUT_FILE" 2>/dev/null || echo 0)
    if [ "$size" -ge 10000 ]; then
        break
    fi
    echo "[headless] capture $attempt looks empty (${size}B); retrying…"
    sleep 2
done
echo "[headless] screenshot saved: $OUTPUT_FILE"

kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true
INNER
)"

echo "[headless] launching '$BINARY' under headless cage (timeout ${CAGE_TIMEOUT}s)…"
timeout --signal=TERM "$CAGE_TIMEOUT" \
    cage -- bash -c "$INNER_SCRIPT" -- \
        "$BINARY" "$OUTPUT_PNG" "$SETTLE_SECS" "${BINARY_ARGS[@]+"${BINARY_ARGS[@]}"}"

if [ -s "$OUTPUT_PNG" ]; then
    echo "[headless] OK — $(file -b "$OUTPUT_PNG")"
else
    echo "[headless] FAILED — no screenshot produced" >&2
    exit 1
fi
