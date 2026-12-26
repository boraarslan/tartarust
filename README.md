# tartarust

A from-scratch Linux driver and control app for the **Razer Tartarus Pro** keypad
(`USB 1532:0244`), written in Rust, with a [GPUI](https://gpui.rs) desktop UI
styled after Razer Synapse (an original design — not a clone). The name is just
*Tartarus* + *Rust*.

No kernel module, no OpenRazer. A userspace daemon owns the device over `hidraw`
feature reports + `evdev`/`uinput`, and the UI/CLI drive it over a local IPC
socket.

> Status: early development. See **Status** below for what is built and verified
> vs. in progress. Reverse-engineered from the OpenRazer protocol + on-device
> validation; see [`docs/research/`](docs/research/).

## Features (target = Synapse parity)

- **Remapping + Hypershift** — grab the keypad and remap every input to keys,
  mouse buttons, macros, profile switches, program launches, etc., with a
  hold-to-shift secondary layer.
- **Chroma lighting** — brightness, speed and effects (static / breathing / spectrum /
  wave / reactive / starlight) and per-key custom frames.
- **Profiles** — multiple software profiles (the Pro has no onboard profile
  memory), plus portable export/import (CLI or UI) for moving profiles between
  machines. A profile linked to an application is active while that application
  has the focus; after that, the profile you chose last is active again.
- **Macros** — recorded key/button/delay sequences.
- **Naga V3 Pro** — bind the 6 and 12 button side plates and eight more buttons, set
  its light, and see battery and side plate, over cable, dongle or Mouse Dock Pro.
  Any key, also one of the keypad, can change its scroll mode and its DPI stage. A picked
  stage stays after a sleep of the mouse and on every connection, until the daemon ends.
  The desktop shows a notification when its battery falls to 25, 10 and 5 percent.
  Pointer, wheel and the main buttons stay with the desktop.
- **Mouse Dock Pro** — its light, and pairing a mouse to it.
  The driver changes what the mouse and the dock do now, not what they have stored.
  DPI stages, polling rate, lift-off distance and the like are stored in the mouse, and only
  by a save. A save also stores the light of the mouse's default profile there, which the
  mouse then shows after a sleep and without the driver.
  The scroll mode is the exception: the mouse has a single value for it, so a key that is
  bound to it changes that one, as the mouse's own button does.
- **Analog actuation** — per-key actuation points / dual-step, working out of
  the box: the byte→key map is a device-family constant and ships built into
  the daemon (see [`docs/research/03-analog-actuation.md`](docs/research/03-analog-actuation.md)).

The keypad can be plugged in, unplugged and replugged while the daemon runs.

## Architecture

A Cargo workspace; core is cleanly split from UI.

| Crate | Role |
|---|---|
| `tartarust-protocol` | The 90-byte Razer HID report (`deku`) + typed command set (device info, lighting). No I/O. `#![forbid(unsafe_code)]`. |
| `tartarust-hid` | `hidraw` transport — `SET`/`GET` feature reports with the busy/EPIPE retry handshake. |
| `tartarust-ipc` | The daemon↔client messages (newline-delimited JSON), the config types, and the client that the CLI and the UI share. |
| `tartarust-daemon` | The background service: **sole device owner**. Runs the `evdev`→`uinput` remap engine and serves the IPC socket. |
| `tartarust-cli` | `tartarust` — scriptable client + diagnostics. |
| `tartarust-ui` | The GPUI desktop app — a thin IPC client. |

Exactly one process (the daemon) holds the device; the UI and CLI never touch it
directly. The daemon exposes its state over a Unix socket at
`$XDG_RUNTIME_DIR/tartarust.sock`. A client says which version of the protocol it
speaks, subscribes, and then gets the whole state after every change.

If the config file is broken, the daemon still runs, but it leaves the keypad and the
file alone. The UI and `tartarust info` show the line. Repair the file and run
`tartarust service restart`.

## Build

```sh
cargo build --release        # all three binaries
cargo test --workspace       # unit + integration tests
cargo install --path .       # installs tartarust-daemon, tartarust, tartarust-ui
```

The bin targets live in the root `tartarust` package (thin shims over the member
crates), so a single `cargo install` ships all three binaries.

System deps (Arch): `libxkbcommon fontconfig` (linked by the GPUI UI) and
`systemd-libs` (libudev, linked by the daemon), usually already installed, and a
Vulkan driver at runtime, plus `cage` + `grim` for headless UI dev.

## Install

```sh
cargo install --path .              # installs tartarust-daemon, tartarust, tartarust-ui
sudo ./scripts/install-udev.sh      # access to the keypad, see Device access
tartarust service install           # starts the daemon now and at every login
```

After an update, run the first and the last command again. The service is
`~/.config/systemd/user/tartarust.service`. If the daemon is killed, systemd takes
the keypad out of analog mode, so that it types, and starts the daemon again.

```sh
journalctl --user -u tartarust                 # its log
tartarust service restart
systemctl --user disable --now tartarust       # stop it and do not start it again
```

The installed `tartarust-ui` integrates itself with the desktop on launch:

- **Desktop entry + icon** — the first launch writes
  `~/.local/share/applications/tartarust-ui.desktop` (named after the binary so
  window managers match the window to the entry) and a scalable icon
  (refreshed automatically if the binary moves). To (re)install explicitly
  without opening a window: `tartarust-ui install-desktop`.
- **Daemon start** — if no daemon answers on the control socket, the UI asks
  systemd to start the service. If that fails, the window says why.

Opt-outs (set to `1`): `TARTARUST_UI_NO_DESKTOP_INSTALL` skips the entry/icon
install, `TARTARUST_UI_NO_AUTOSTART` skips the daemon start (the headless screenshot
harness sets both).

## Device access

The control `hidraw` node, the keypad's `/dev/input/event*` nodes, and
`/dev/uinput` are root-owned by default. Install the shipped udev rule to grant
the user at the screen access. Any program of that user can then create key presses, too:

```sh
sudo ./scripts/install-udev.sh     # installs docs/packaging/70-tartarust.rules
```

On some systems `systemd-logind` already grants the seat user an ACL on these
nodes, in which case the daemon runs without the rule.

## Usage

```sh
# Inspect (safe — does not grab the device)
tartarust discover            # list the Tartarus input nodes
tartarust info                # daemon version, keypad, focused window, problems, key delays (JSON)

# Find the name of a control for the config file
tartarust discover-keys       # grabs the keypad; prints each key and its place; Ctrl-C

# Find the window class for a profile's linked app: focus the app within 5 seconds
sleep 5; tartarust info       # printed as `last_window`

# Make the keypad type again after the daemon was killed in analog mode
tartarust restore-normal

# Run the daemon in this terminal, after stopping the service
tartarust run [--config PATH] # config defaults to $XDG_CONFIG_HOME/tartarust/config.toml

# Drive a running daemon
tartarust profile list
tartarust profile switch "MMO Grind"
tartarust brightness 200
tartarust lighting set static --color 00ff00
tartarust auto-switch on
tartarust bind key-01 KEY_LEFTCTRL KEY_C       # in the active profile
tartarust unbind key-01
tartarust profile save                         # or the changes end with the daemon

# The Naga V3 Pro. It has profiles of its own: add --device mouse
# Controls: plate12-01 to -12, plate6-01 to -06, dpi-up, dpi-down, scroll-mode, ai-prompt,
# ring-finger, profile-button, tilt-left, tilt-right
tartarust bind plate12-01 KEY_F5
tartarust bind dpi-up --action '{ type = "macro", name = "hello" }'
tartarust unbind dpi-up                        # it changes the DPI again
tartarust profile create Work --device mouse
tartarust profile link Work firefox --device mouse
tartarust lighting set static --color 0000ff --device mouse
tartarust mouse get                            # battery, side plate, what it has stored
tartarust mouse dpi 800 1600 --active 1        # waits for `profile save`, which writes it
                                               # into the mouse; see `mouse --help` for more

# The Mouse Dock Pro: its light, and the mice paired to it
tartarust lighting set static --color 00ff00 --device dock
tartarust brightness 120 --device dock
tartarust lighting reset --device dock     # show the light that the dock has stored
tartarust dock pair           # with the mouse on 2.4 GHz and one of its buttons held
tartarust dock unpair

# Move profiles between machines / installs (bundles include referenced macros)
tartarust profile export "MMO Grind" -o grind.toml
tartarust profile import grind.toml            # add --force to overwrite
tartarust profile import other-config.toml     # every keypad profile of a config file
# An import lists the programs that its keys start and asks. Without a terminal, add --yes.
```

See [`docs/examples/config.toml`](docs/examples/config.toml) for the config
format (binds, a Hypershift layer, macros, lighting).

## UI development — headless only

**The UI must never spawn a window on your physical displays during development.**
It is run exclusively inside a headless [`cage`](https://github.com/cage-kiosk/cage)
compositor and screenshotted with `grim`:

```sh
cargo build --bin tartarust-ui
./scripts/headless-screenshot.sh ./target/debug/tartarust-ui   # -> screenshots/ui.png
TARTARUST_SCREEN=naga-lighting ./scripts/headless-screenshot.sh ./target/debug/tartarust-ui
```

`TARTARUST_SCREEN` is a device (`tartarus`, `naga`, `dock`) and one of its pages.
`TARTARUST_LAYER=hypershift` opens the other layer. The approved design is in
[`docs/design/v6-multi-device`](docs/design/v6-multi-device/README.md).

Never run the UI binary bare. See
[`docs/research/04-headless.md`](docs/research/04-headless.md).

## Versioning

The whole workspace ships one version, defined once in `[workspace.package]` in
the root `Cargo.toml`; the root package and all six member crates inherit it via
`version.workspace = true`. Bump that single field to move everything together.
See [`CLAUDE.md`](CLAUDE.md) for the policy.

## Status

Built & hardware-validated: the protocol/HID layer (firmware read + all Chroma
effects accepted by the device), the daemon as device-owner + IPC server, and the
full UI wired to the daemon (with a graceful "daemon offline" path).

In progress: end-to-end validation of the remap pipeline, and hardening. Analog actuation ships with the built-in byte→key map
(hardware-confirmed, identical across units).

## License

GPL-3.0-or-later.
