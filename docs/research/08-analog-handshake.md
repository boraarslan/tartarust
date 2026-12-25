# Analog enable — decoded from Synapse's Windows login capture

Source: `Tartarus Initial Login.pcapng` (usbmon, Windows + Synapse). After this
handshake the device emits analog pressure on interface 1. 33 SET_REPORT (90-byte
Razer reports, `wValue=0x0300`, `wIndex=2` = control interface 2) + 18 GET responses.

## The load-bearing finding

```
frame 119:  status=00 tid=07 class=00 id=04 dsize=02 args=[03 00] crc=05
```

`class 0x00 / id 0x04` = **`set_device_mode`**; `args=[0x03,0x00]` = **mode 0x03 = DRIVER**.
This is the ONLY state-changing, non-lighting command in the handshake, and it is
what enables analog: in DRIVER mode the device stops sending normal keyboard HID
and emits the raw per-key analog reports (`0x04/0x05/0x06` on interface 1).

We had been deliberately skipping `set_device_mode` (flagged as "resets the Pro",
matching OpenRazer which omits it). The capture supersedes that: Synapse sends it
routinely and the device stays enumerated. **Not sending it is exactly why our
`analog_read` saw nothing.**

NOTE: there is **no `class 0x02 / id 0x12`** (actuation-point config) in this
capture. Analog *read* is gated solely by DRIVER mode; per-key actuation
thresholds are a separate command, to be captured later from the Calibration UI.

## Device modes (`set_device_mode`, class 0x00 id 0x04, dsize 0x02, args=[mode, 0x00])

- `0x00` = NORMAL (standard HID keyboard — restore this on exit)
- `0x03` = DRIVER (raw/analog reports; no normal keystrokes)

## Full handshake (chronological, tid/class/id/dsize/first-16-args)

```
89  tid=00 00/81 get_firmware_version
91  tid=01 00/82 get_serial
95  tid=02 00/86 dsize=03                (unknown get; repeated 95/103/111/165/169/185)
99  tid=01 00/87 dsize=04                (unknown get)
107 tid=02 00/82 get_serial (again)
115 tid=06 00/84 get_device_mode
119 tid=07 00/04 args=[03 00]  *** set_device_mode(DRIVER) — ANALOG ENABLE ***
125 tid=08 0f/02 args=[00 00 08 ...]     (matrix effect)
129 tid=0a 00/84 get_device_mode (confirm)
133 tid=0b 0f/02 args=[00 00 08 ...]     (matrix effect)
137..159,173,179  0f/03 dsize=44         (set_custom_frame — lighting paint, per-key RGB)
161 tid=03 00/84 get_device_mode
175 tid=06 03/80 args=[00 0c 00]         (class 0x03 get — unknown)
181 tid=07 07/8b dsize=05                (class 0x07 get — unknown)
189 tid=09 0f/04 args=[01 00 00]         set_brightness
```

The `0x86`/`0x87`/`0x03·80`/`0x07·8b` are reads (high-bit id = get) and not
required to enable analog. The `0f/02` + `0f/03` + `0f/04` are lighting/brightness
(Synapse painting the keypad on login). The single required enable is frame 119.

## Fix

1. `tartarus-protocol`: add `set_device_mode(mode: u8)` → class 0x00, id 0x04,
   data_size 0x02, args `[mode, 0x00]`. Constants `DEVICE_MODE_NORMAL=0x00`,
   `DEVICE_MODE_DRIVER=0x03`. (We already have `get_device_mode`.)
2. Analog path: open the control interface (iface 2), send
   `set_device_mode(DRIVER)`, then read analog from interface 1. **Always restore
   `set_device_mode(NORMAL)` on every exit path** (Drop guard + signal handler) so
   the keypad isn't left mute (driver mode = no normal keystrokes).
3. tid: use our existing class-0x00 convention (0xFF — already proven by the
   firmware read); Synapse used incrementing tids, but the tid is just an echo.
4. Verify the fd survives the mode switch (no USB re-enumeration); reopen if needed.

The raw data (`analog-set.tsv`, `analog-get.tsv`) is not in the repository.
