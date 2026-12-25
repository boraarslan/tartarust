# Research: Headless Wayland Testing Under `cage`

**Goal:** run a Wayland app in a fully headless environment that never touches the user's physical monitors, and capture a screenshot for visual debugging. The mechanism is `cage` (a wlroots-based Wayland kiosk compositor) started with the wlroots headless backend.

This section is **documentation only**. No GUI or compositor is launched here.

---

### How It Works

`cage` is a single-app kiosk compositor built on `wlroots`. When wlroots is told `WLR_BACKENDS=headless`, it creates virtual outputs backed entirely in RAM — no DRM, no physical display, no connection to any existing Wayland or X11 session.

Cage calls `wl_display_add_socket_auto()` internally (see [cage.c line 625](https://github.com/cage-kiosk/cage/blob/master/cage.c#L625)), which picks a socket name automatically (typically `wayland-1`, `wayland-2`, etc.) and ignores any pre-set `WAYLAND_DISPLAY`. After the socket is created, cage calls `setenv("WAYLAND_DISPLAY", socket, true)` to propagate the actual socket name to all child processes. Any app launched by cage therefore inherits the correct socket and renders into the headless virtual framebuffer.

**Consequence for session isolation:** you cannot control the socket *name* cage uses from outside — cage always picks it automatically. What guarantees isolation is `WLR_BACKENDS=headless`: because there is no DRM or physical display backend, cage has no path to your real monitors regardless of what `WAYLAND_DISPLAY` is set to. The `grim` screenshot client works because it runs *inside* cage's child command and inherits the overwritten `WAYLAND_DISPLAY` that cage set.

`grim` (a wlr-screencopy client) can then capture that framebuffer to a PNG.

---

### Environment Variables Reference

**wlroots (cage's compositor library) — from `wlroots/docs/env_vars.md`:**

| Variable | Effect |
|---|---|
| `WLR_BACKENDS=headless` | Use only the headless backend (no DRM, libinput, Wayland-nest, or X11) |
| `WLR_HEADLESS_OUTPUTS=1` | Number of virtual outputs when using the headless backend |
| `WLR_RENDERER=pixman` | Force the Pixman (CPU software) renderer instead of GLES2; required on machines without GPU |
| `WLR_RENDERER_ALLOW_SOFTWARE=1` | Explicitly permit software rendering (older wlroots; may not be needed on current wlroots) |
| `WLR_LIBINPUT_NO_DEVICES=1` | Suppress the "no input devices found" error when libinput backend is also active; not needed with `WLR_BACKENDS=headless` but harmless |
| `WLR_NO_HARDWARE_CURSORS=1` | Use software cursors (not needed in headless, but useful if mixing backends) |

Source: [wlroots/docs/env_vars.md](https://github.com/swaywm/wlroots/blob/master/docs/env_vars.md)

**Wayland session isolation:**

`WAYLAND_DISPLAY` is *not* a useful control knob when using cage: cage picks its own socket name via `wl_display_add_socket_auto()` and overwrites `WAYLAND_DISPLAY` in the environment of its child command. Isolation comes entirely from `WLR_BACKENDS=headless` — no DRM backend means no physical output regardless of socket name. The old advice to `unset WAYLAND_DISPLAY` (from cage#305) is harmless: it prevents cage's child from accidentally inheriting a stale live-session socket before cage overwrites it, but it has no effect on which socket cage opens.

**Software rendering (when no GPU is available at all):**

The wlroots GLES2 renderer panics with `Assertion 'wlr_texture_is_gles2(wlr_texture)' failed` when asked to run without hardware GL ([sway issue #6419](https://github.com/swaywm/sway/issues/6419)). The fix is `WLR_RENDERER=pixman`, which switches the entire compositor to CPU rendering.

---

### `grim` and wlr-screencopy

`grim` implements the `wlr-screencopy-unstable-v1` Wayland protocol to capture compositor output. It must connect to the **same** Wayland socket as the compositor you want to capture. In the cage recipe below, `grim` runs *inside* cage's child shell, so it inherits the `WAYLAND_DISPLAY` that cage set for its children — no manual socket name is needed.

Basic usage inside a cage child command:

```sh
# WAYLAND_DISPLAY is already set correctly by cage for any process it spawns
grim /tmp/screenshot.png
```

`grim` can also target a specific output (`-o OUTPUT_NAME`) and crop to a geometry (`-g "x,y WxH"`). For a single-output headless setup with one virtual display, `grim /tmp/screenshot.png` captures everything.

Source: [ArchWiki — Screen capture — Wayland](https://wiki.archlinux.org/title/Screen_capture#Wayland)

---

### Concrete Shell Script Recipe

The following script launches an arbitrary GUI binary under a headless `cage` instance on its own isolated Wayland socket, waits for the app to settle, captures a screenshot, kills the app, and exits. Cage exits automatically when its inner shell command returns.

**Prerequisites:** `cage`, `grim`, `wlr-randr` (optional, for output introspection) installed on the system.

```bash
#!/usr/bin/env bash
# headless-screenshot.sh <binary> [args...]
#
# Runs <binary> under a headless cage compositor (wlroots headless backend),
# captures a screenshot to /tmp/headless-screenshot.png, and exits.
# Never touches the user's physical monitors or live Wayland session.
#
# Usage:
#   ./headless-screenshot.sh /path/to/my-app
#   ./headless-screenshot.sh firefox --headless   # any Wayland GUI app
#
# Requirements: cage grim
# Optional:     wlr-randr (to verify output is up before screenshotting)
#
# References:
#   https://github.com/swaywm/wlroots/blob/master/docs/env_vars.md
#   https://github.com/cage-kiosk/cage/issues/305
#   https://github.com/swaywm/sway/issues/6419

set -euo pipefail

BINARY="${1:?Usage: $0 <binary> [args...]}"
shift
BINARY_ARGS=("$@")

OUTPUT_PNG="${HEADLESS_OUTPUT:-/tmp/headless-screenshot.png}"
SETTLE_SECS="${SETTLE_SECS:-2}"    # tune upward for slow-starting apps

# ---------------------------------------------------------------------------
# wlroots environment
# ---------------------------------------------------------------------------
export WLR_BACKENDS=headless        # no DRM, no X11, no nesting — pure virtual
export WLR_HEADLESS_OUTPUTS=1       # one virtual output
export WLR_RENDERER=pixman          # CPU software renderer; required if no GPU
                                    # (avoids gles2 assertion crash)
export WLR_RENDERER_ALLOW_SOFTWARE=1  # belt-and-suspenders for older wlroots

# ---------------------------------------------------------------------------
# Wayland session isolation
# ---------------------------------------------------------------------------
# NOTE: You cannot control the socket name cage uses. cage calls
# wl_display_add_socket_auto() internally and then overwrites WAYLAND_DISPLAY
# in its child's environment with the actual socket it chose.
# Isolation is guaranteed by WLR_BACKENDS=headless (no DRM = no physical
# output path), not by the socket name.
#
# We unset WAYLAND_DISPLAY to prevent cage's child from briefly seeing the
# live-session socket before cage overwrites it. This matches the pattern
# from cage#305 and is safe to do.
unset WAYLAND_DISPLAY

# Make sure we have a runtime dir.
# /tmp is 1777; libwayland validates XDG_RUNTIME_DIR is mode 0700.
# Create a private directory to avoid permission errors.
RUNTIME_DIR="${XDG_RUNTIME_DIR:-}"
if [ -z "$RUNTIME_DIR" ] || [ "$RUNTIME_DIR" = "/tmp" ]; then
    RUNTIME_DIR="$(mktemp -d)"
    chmod 700 "$RUNTIME_DIR"
fi
export XDG_RUNTIME_DIR="$RUNTIME_DIR"
export XDG_SESSION_TYPE=wayland

# LIBGL_ALWAYS_SOFTWARE=1 is an optional belt-and-suspenders: forces Mesa to
# use llvmpipe / softpipe if any GL call makes it through anyway.
# Uncomment if you see GL init errors from the app itself (not wlroots):
# export LIBGL_ALWAYS_SOFTWARE=1

# ---------------------------------------------------------------------------
# Inner script that cage runs as its single application.
# cage exits when this script returns.
# ---------------------------------------------------------------------------
INNER_SCRIPT="$(cat <<'INNER'
set -eu

# Trap to kill background jobs on exit
cleanup() {
    kill "$(jobs -p)" 2>/dev/null || true
}
trap cleanup EXIT INT TERM

APP_BIN="$1"; shift
OUTPUT_FILE="$1"; shift
SETTLE="$1"; shift

# Launch the GUI app in the background (inside cage's Wayland session)
"$APP_BIN" "$@" &
APP_PID=$!

# Wait for the app to render its first frame
sleep "$SETTLE"

# Capture screenshot via wlr-screencopy; WAYLAND_DISPLAY is already set to
# cage's socket, so grim connects to the right compositor automatically.
grim "$OUTPUT_FILE"

echo "Screenshot saved: $OUTPUT_FILE"

# Signal the app to exit; cage will exit when the inner shell returns
kill "$APP_PID" 2>/dev/null || true
wait "$APP_PID" 2>/dev/null || true
INNER
)"

# ---------------------------------------------------------------------------
# Launch cage
# cage runs INNER_SCRIPT as its kiosk app.
# The --:-- separator passes everything after it as the command to cage.
# ---------------------------------------------------------------------------
exec cage -- bash -c "$INNER_SCRIPT" -- \
    "$BINARY" "$OUTPUT_PNG" "$SETTLE_SECS" "${BINARY_ARGS[@]+"${BINARY_ARGS[@]}"}"
```

**Usage:**

```sh
# Screenshot a desktop app
./headless-screenshot.sh ./target/release/my-app

# Longer settle time for a heavy app
SETTLE_SECS=5 ./headless-screenshot.sh /usr/bin/firefox

# Custom output path
HEADLESS_OUTPUT=/var/ci/artifacts/ui-snapshot.png ./headless-screenshot.sh ./my-app
```

---

### Caveats and Known Issues

**Pointer/input in headless mode:** `wlrctl pointer move` / `click` does not work with the headless backend (wlroots issue surfaced in [cage#305](https://github.com/cage-kiosk/cage/issues/305)). The headless backend has no virtual input device — it only provides a virtual output. This means the screenshot captures the initial render state; interactive testing (click, type) is not possible with this approach alone. For interactive testing, consider `wlr-virtual-pointer` via a compositor that supports it, or an XWayland / Xvfb-based setup.

**Socket cleanup:** if cage crashes or is killed before the socket file is removed, a `$XDG_RUNTIME_DIR/wayland-N` socket file (where N is whatever `wl_display_add_socket_auto` picked) may linger. It is harmless but can be cleaned up with `ls "$XDG_RUNTIME_DIR"/wayland-*` to find it. Because we use a `mktemp -d` runtime dir in the script, the whole directory can be removed on cleanup: `rm -rf "$RUNTIME_DIR"` after cage exits.

**Output resolution:** the headless backend defaults to some resolution (typically 1920×1080 or whatever wlroots picks). To set a specific resolution, `wlr-randr` can be called from inside the inner script after the app starts: `wlr-randr --output HEADLESS-1 --mode 1280x720`.

---

### Sources

- [wlroots/docs/env_vars.md](https://github.com/swaywm/wlroots/blob/master/docs/env_vars.md) — authoritative env var list
- [cage-kiosk/cage#305](https://github.com/cage-kiosk/cage/issues/305) — headless backend with cage + grim script pattern
- [swaywm/sway#6419](https://github.com/swaywm/sway/issues/6419) — `WLR_RENDERER=pixman` + `WLR_RENDERER_ALLOW_SOFTWARE=1` for GPU-less headless
- [ArchWiki — Screen capture](https://wiki.archlinux.org/title/Screen_capture) — grim usage
- [Jente Hidskes — Cage: the Wayland kiosk](https://www.hjdskes.nl/projects/cage/) — cage description
