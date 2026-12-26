# tartarust — project instructions

A from-scratch userspace driver suite for the **Razer Tartarus Pro** keypad
(`USB 1532:0244`): a device-owning daemon + a CLI + a GPUI desktop UI, all in
one Cargo workspace. See [`README.md`](README.md) for the user-facing overview.

## Workspace layout

Root package `tartarust` ships three thin bin shims (`src/bin/*.rs`) so a single
`cargo install --path .` installs all binaries. All real code lives in the member
crates:

| Crate | Binary / lib | Role |
|---|---|---|
| `tartarust-protocol` | lib | 90-byte HID report + typed command set, no I/O |
| `tartarust-hid` | lib | `hidraw` transport (SET/GET feature reports) |
| `tartarust-ipc` | lib | daemon↔client wire schema + shared domain types |
| `tartarust-daemon` | `tartarust-daemon` | sole device owner; evdev→uinput remap engine + IPC server |
| `tartarust-cli` | `tartarust` | scriptable client + diagnostics |
| `tartarust-ui` | `tartarust-ui` | GPUI desktop app (thin IPC client) |

## Versioning

- **One version for the entire workspace.** It is defined in exactly one place —
  `version` under `[workspace.package]` in the root `Cargo.toml` — and the root
  package plus all six member crates inherit it with `version.workspace = true`.
  Do not add a literal `version = "x.y.z"` to any member crate; that would let
  them drift.
- **Current version: `0.3.0`.** To release a new version, edit that single
  `[workspace.package].version` field and everything moves together.
- **Semver intent:** pre-1.0, treat `0.MINOR.PATCH` as breaking-allowed on
  `MINOR`. The `tartarust-ipc` wire schema is the compatibility surface between a
  running daemon and its clients. With every change to a message, raise
  `PROTOCOL_VERSION`, store its new samples (the failing test in `tartarust-ipc` says
  how) in place of the older ones, and bump `MINOR`. The daemon turns away clients with another number, so restart
  it after IPC changes.

## Common commands

```sh
cargo build --release        # all binaries (needs libudev; UI: gpui — needs libxkbcommon + fontconfig)
cargo test --workspace       # unit + integration tests
cargo install --path .       # installs tartarust-daemon, tartarust, tartarust-ui
cargo build --bin tartarust-ui && ./scripts/headless-screenshot.sh ./target/debug/tartarust-ui
```

## Hard rules

- **The UI is headless-only in dev.** Never spawn a `tartarust-ui` window on a
  physical display — run it exclusively inside the headless `cage` harness
  (`scripts/headless-screenshot.sh`). It shows sample data unless
  `TARTARUST_UI_SAMPLE_DATA=0`, which connects to `TARTARUST_SOCKET`. The harness sets
  `TARTARUST_UI_NO_AUTOSTART=1` and `TARTARUST_UI_NO_DESKTOP_INSTALL=1`.
- **The daemon is the single device owner.** Exactly one process holds the
  device (`hidraw` + EVIOCGRAB on every keyboard node of the keypad, boot as
  well as NKRO, because the thumb cluster arrives only on the boot node). The UI
  and CLI only talk to it over the control socket
  (`$XDG_RUNTIME_DIR/tartarust.sock`, override
  `TARTARUST_SOCKET`). Only grab the supported devices, matched by exact USB ID:
  the Tartarus Pro (`1532:0244`) and the Naga V3 Pro (`1532:00e7` cable,
  `1532:00e8` dongle, `1532:00a4` Mouse Dock Pro). Of the mouse and
  the dock, the daemon opens the control node, the node with the notices, and the keyboard node of the side
  plate (interface 2). It grabs only the last one, and never opens the event node of the pointer. By
  itself it writes only live values. What the mouse has stored, its light included, is changed by a save
  of the user and nothing else (`tartarust-protocol/src/stored.rs`), except the scroll mode, for which the
  mouse has a single value: a key bound to it changes that, as the mouse's own button does.
- **Tests never type on the desktop.** Press a key of a uinput keyboard only after it was grabbed; the
  helpers in `crates/tartarust-daemon/tests/support/mod.rs` check that.
- CI (`.github/workflows/ci.yml`) gates on `cargo fmt --all --check`,
  `cargo clippy --workspace --all-targets -- -D warnings`, and
  `cargo test --workspace`. Keep the tree rustfmt-clean and clippy-clean; run
  those three locally before pushing.
