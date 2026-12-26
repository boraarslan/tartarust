# tartarust

A Linux driver and desktop app for the Razer Tartarus Pro keypad, the Naga V3 Pro mouse and the
Mouse Dock Pro. Bind keys, set the lighting and tune the devices from a desktop app or the
command line.

It runs as a normal user program: no kernel module, no OpenRazer, no root after the setup.

![The keypad page, with a macro on key 15](docs/images/keypad.png)

This project has nothing to do with Razer. What it knows about the devices comes from
[OpenRazer](https://github.com/openrazer/openrazer) and from recordings of real devices.

## Devices

| Device | USB ID | Connection |
|---|---|---|
| Tartarus Pro | `1532:0244` | cable |
| Naga V3 Pro | `1532:00e7`, `1532:00e8` | cable, its own dongle, or the Mouse Dock Pro. Not Bluetooth |
| Mouse Dock Pro | `1532:00a4` | cable |

You don't need all of them. Each one can be plugged in and out while tartarust runs.

It is developed with one of each. The mouse is mostly used through the dock, so its cable and dongle
have had less testing.

## Features

**All devices**

- Lighting: static, breathing, spectrum, wave, reactive and starlight, as far as the device knows them.

**Keypad and mouse**

- Bind a key to a key combination, a mouse button, a macro, a program or another profile. Any key can
  also change the DPI stage or the scroll mode of the mouse.
- Hypershift: while you hold one key, all others have a second set of binds.
- Profiles, which can switch by themselves with the focused window (on Hyprland and X11).

**Tartarus Pro**

- Analog mode: set how deep each key has to be pressed, and give it a second action further down.
- A colour for each key.
- Export and import of profiles.

**Naga V3 Pro**

- Binds for the 6 and 12 button side plates and for eight more buttons. Left, right, middle click and
  the wheel stay as they are.
- DPI stages, polling rate (up to 8000 Hz through the dock), lift-off distance, scroll mode and sleep time.
- A desktop notification when the battery falls to 25, 10 and 5 percent.

**Mouse Dock Pro**

- Pairing a mouse to it.

![The mouse page, with a bind on side button 1](docs/images/mouse.png)

## Install

You need a Linux desktop with systemd, a Vulkan driver, and Rust 1.95 or newer.

```sh
# Arch
sudo pacman -S --needed base-devel libxkbcommon libxkbcommon-x11 fontconfig freetype2 systemd-libs

# Ubuntu
sudo apt install build-essential pkg-config libxkbcommon-dev libxkbcommon-x11-dev \
  libfontconfig1-dev libfreetype-dev libudev-dev
```

Then:

```sh
git clone https://github.com/boraarslan/tartarust
cd tartarust
cargo install --path .            # the daemon, the command line tool and the app
sudo ./scripts/install-udev.sh    # lets your user access the devices
tartarust service install         # starts the daemon now and at every login
tartarust-ui
```

The first start of the app adds it to your application menu.

The udev rule gives the user at the screen access to the devices and to `/dev/uinput`. Any program
of that user can then create key presses, too.

To update, pull and run the same three install commands again.

## Use

A change counts at once. **Save** writes it to the config file. Changes that you haven't saved are
kept when the daemon restarts, and **Discard** goes back to the last save.

Some settings of the mouse are stored in the mouse itself: DPI stages, polling rate, lift-off
distance, sleep time and the light of its default profile. tartarust writes those only when you
save, and they then also count without tartarust. The scroll mode is the exception: a key that
changes it also changes what the mouse has stored.

### Command line

Most of it also works from a terminal. Macros, the depth of the keys and a colour for each key need
the app or the config file. `tartarust --help` lists all commands.

```sh
tartarust info                                 # devices, active profile, problems
tartarust bind key-01 KEY_LEFTCTRL KEY_C       # in the active profile
tartarust bind key-02 --hypershift KEY_F5
tartarust lighting set static --color 00ff00
tartarust profile create Work
tartarust profile link Work firefox            # active while Firefox has the focus
tartarust profile save

tartarust bind plate12-01 KEY_F5               # the mouse
tartarust lighting set none --device mouse
tartarust mouse dpi 800 1600
tartarust dock pair                            # mouse on 2.4 GHz, one of its buttons held
```

### Config file

The config is `~/.config/tartarust/config.toml`. [This example](docs/examples/config.toml) shows every
kind of bind and the names of all keys, and [this one](docs/examples/config-analog.toml) the analog
mode. After an edit by hand, run `tartarust service restart`.

## If something doesn't work

- `tartarust info` lists known problems, such as a broken line in the config file. The app shows them, too.
- `journalctl --user -u tartarust` shows the log.
- `tartarust restore-normal` makes the keypad type again if the daemon was killed in analog mode.
- `systemctl --user disable --now tartarust` stops the daemon and keeps it off.

## Development

| Crate | What it does |
|---|---|
| `tartarust-protocol` | Builds and reads the device commands. No I/O |
| `tartarust-hid` | Sends them over `hidraw` |
| `tartarust-ipc` | Messages between the daemon and its clients, and the config format |
| `tartarust-daemon` | Owns the devices, reads their keys and types through a virtual keyboard |
| `tartarust-cli` | The `tartarust` command |
| `tartarust-ui` | The app, built with [GPUI](https://gpui.rs) |

Only the daemon talks to the devices. The app and the command line tool reach it through a Unix
socket.

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace            # skips tests that need /dev/uinput if you have no access to it
```

During development, run the app only in the headless harness, which needs `cage` and `grim`. It shows
sample data and writes a picture to `screenshots/ui.png`:

```sh
cargo build --bin tartarust-ui
TARTARUST_SCREEN=naga-lighting ./scripts/headless-screenshot.sh ./target/debug/tartarust-ui
```

- [`docs/research`](docs/research): what is known about the devices and their commands
- [`docs/design/v6-multi-device`](docs/design/v6-multi-device/README.md): the design of the app
- [`CLAUDE.md`](CLAUDE.md): rules for the code, versions and the protocol

## License

GPL-3.0-or-later
