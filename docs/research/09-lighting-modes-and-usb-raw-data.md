# 09 — Lighting Modes and USB RAW Data (Tartarus Pro 1532:0244)

**Purpose.** This is the single load-bearing reference for Tartarus Pro lighting: the canonical Razer Chroma effect set, which effects are firmware-resident on *this* device vs. host-rendered Synapse software effects, the exact USB SET_REPORT byte layout for every effect (so a re-implementation is byte-faithful), the custom per-key frame and brightness command formats, and a ranked audit of why "the colours are still wrong" in our current implementation. Every protocol claim is cross-checked against OpenRazer master source (`razerchromacommon.c` / `razerkbd_driver.c`, fetched 2026-06-22), our own `tartarus-protocol`/`tartarus-daemon` code, and the one ground-truth capture we have (`Tartarus Initial Login.pcapng`). Where source and wire disagree, both are recorded.

---

## 1. Canonical Razer Chroma color modes

These are the Chroma "Quick Effects" Razer/Synapse exposes generally. Each row notes the parameters, value ranges/units, scope (whole-device vs per-key/triggered), and whether it is animated by the device firmware or by the host.

| Mode | Colours | Params (range / units) | Scope | Animated by |
|------|---------|------------------------|-------|-------------|
| **None / Off** | 0 | — | whole-device | firmware (static off) |
| **Static** | 1 | RGB | whole-device | firmware |
| **Breathing** | 1, 2, or random | RGB×{0,1,2}; no speed param | whole-device | firmware |
| **Spectrum Cycling** | 0 (full 16.8M cycle) | none exposed at protocol layer | whole-device | firmware |
| **Wave** | 0 (rainbow) | direction (enum: L↔R); speed (Synapse slider, *not* exposed by OpenRazer — fixed 0x28) | whole-device scroll | firmware |
| **Reactive** | 1 | RGB + duration/speed (1..4; Synapse "short/medium/long") | per-key, key-triggered | firmware (per-key trigger) |
| **Starlight** | 0, 1, or 2 | RGB×{0,1,2} + speed (1..3) | whole-device twinkle | firmware |
| **Ripple** | 1 or random | colour + refresh_rate (s) | per-key, key-triggered | **software (host)** |
| **Audio Meter** / Audio Visualizer | "colour boost" | system audio level | whole-device | **software (host)** |
| **Fire** | 0 | none | whole-device | **software (host)** |
| **Custom / per-key** | per-key | up to N RGB cells | per-key | firmware buffer, host-driven for animation |

**Colour ordering on the wire is RGB** (`struct razer_rgb { u8 r; u8 g; u8 b; }`, `razercommon.h`). There is no GRB swizzle anywhere in `razerchromacommon.c` (grep-confirmed). First byte = Red (source comment: "RGB 0xFF0000 = red").

**Brightness is not an effect.** It is a separate global scalar (0..255) applied over whatever effect is running; setting an effect does not change brightness and vice-versa. Synapse surfaces it as a 0–100% slider + on/off toggle; "off" = brightness 0 (effect state retained), which is distinct from effect "None" (effect cleared).

---

## 2. Tartarus Pro firmware-supported modes (vs software effects to exclude)

In OpenRazer the Tartarus Pro is `class RazerTartarusPro(_RippleKeyboard)` (`keyboards.py:211`):
`DRIVER_MODE = False`, `HAS_MATRIX = True`, `DEDICATED_MACRO_KEYS = True`, `MATRIX_DIMS = [1, 21]` (1 row × 21 cols). It subclasses `_RippleKeyboard` (a **software** effect engine → `RippleManager`) but **no** wheel / profile-LED / onboard-memory mixin. So it has no `set_wheel_effect`, no profile-LED RGB, no onboard storage.

All lighting goes through the **EXTENDED-MATRIX** command family:
`command_class = 0x0F`; `command_id = 0x02` (effect setters), `0x03` (custom-frame upload), `0x04` (brightness set), `0x84` (brightness get). Effects target `VARSTORE (0x01)` + `BACKLIGHT_LED (0x05)`; brightness targets `ZERO_LED (0x00)`. Per-device `transaction_id = 0x1F` for **all** effects **except the three breathing variants**, which use `0x3F`.

### Firmware-resident effects (device runs the animation autonomously)

The Pro's probe (`razerkbd_driver.c:5642-5652`) creates exactly these sysfs lighting files:
`matrix_effect_custom`, `matrix_effect_reactive`, `matrix_custom_frame`, `matrix_effect_wave`, `matrix_effect_starlight`, `matrix_effect_spectrum`, `matrix_effect_static`, `matrix_effect_breath`, `matrix_effect_none`.

That enumerates the firmware effect set: **None, Static, Breathing, Spectrum, Wave, Reactive, Starlight, Custom** (+ the `custom_frame` per-row upload that feeds Custom). `effect_id` values: none=0x00, static=0x01, breathing=0x02, spectrum=0x03, wave=0x04, reactive=0x05, starlight=0x07, custom=0x08. (Note: 0x06 is unused for this device.)

### Software-only effects (host streams per-key frames; **exclude from any firmware re-implementation**)

Synapse 3 lists three further Quick Effects that are **not** firmware effects on this device — there is no `effect_id` and no daemon method for them in OpenRazer (grep for fire/audio/vu in `razerchromacommon.c` + `keyboards.py` returns nothing):

- **Ripple** — `RippleManager`/`RippleEffectThread` (`daemon/.../misc/ripple_effect.py`). A host thread wakes every `_refresh_rate` (default 0.040 s = 40 ms), computes the radiating-ring RGB matrix, and pushes it via `_set_key_row` (custom-frame upload) + `_set_custom_effect` (display). DBus: `setRipple(y,y,y,d)` / `setRippleRandomColour(d)` (`chroma_keyboard.py:604,631`). Stops the moment the daemon stops.
- **Audio Meter / Audio Visualizer** — exists only inside Synapse; samples system audio, streams per-key frames via the custom-frame path. No OpenRazer support at all.
- **Fire** — exists only inside Synapse; renders the flame per-key frame-by-frame and streams via custom-frame.

**Chroma Studio** (layered effect composer) is likewise all host-driven custom-frame streaming; none of it is firmware-resident animation.

### Pro vs V2 vs Chroma (disambiguation)

- **Tartarus Pro = 0x0244**, `MATRIX_DIMS [1,21]`, analog optical switches, `DRIVER_MODE=False`. **Do NOT send `set_device_mode(0,0)` at probe** — the Pro is explicitly skipped (`razerkbd_driver.c:5789-5793`) because it resets on that command.
- **Tartarus V2 = 0x022B**, `MATRIX_DIMS [4,6]`, mecha-membrane; same extended-matrix effect handlers as the Pro **plus** wheel/profile methods the Pro lacks.
- **Tartarus Chroma = 0x0208**, non-matrix (3 fixed zones, profile LEDs), different effect model entirely.

The Pro and V2 are **byte-identical** for the 8 firmware effects (same constructors, same clamps, same tids). The only Pro-specific quirks: `MATRIX_DIMS [1,21]`, the breath tid-0x3F path, the custom-frame tid-0x1F grouping, and the probe-time `device_mode` skip.

---

## 3. Per-effect USB RAW BYTE tables (the load-bearing reference)

### 3.1 Transport framing (wire-verified)

Lighting commands are USB **SET_REPORT** control transfers:
`bmRequestType=0x21`, `bRequest=0x09` (SET_REPORT), `wValue=0x0300` (report type 0x03=Feature, report id 0x00), `wIndex=0x0002` (control interface 2), `wLength=90`.

The 90-byte payload is the Razer report (our `report.rs` model):

```
[0]      status
[1]      transaction_id
[2..4]   remaining_packets (BE)
[4]      protocol_type
[5]      data_size
[6]      command_class
[7]      command_id
[8..88]  arguments (80 bytes)
[88]     crc            (= XOR of bytes 2..=87)
[89]     reserved
```

CRC = XOR(bytes 2..=87). This was recomputed for every captured frame and reproduces the wire crc byte exactly (frame 189→0x09, 125→0x03, 137→0x5c, 159→0x51, 179→0x5b), validating the whole offset model. Note the indices `[6]=command_class`, `[7]=command_id` are *report offsets*; in the per-effect tables below, `arguments[]` indices are **relative to the 80-byte argument block** (i.e. `arguments[0]` is report byte `[8]`).

### 3.2 Full effect command table (Tartarus Pro 0x0244)

`class`/`id`/`data_size` are header bytes; `arguments[]` shown as `index:value` into the argument block; `tid = transaction_id`. All from `razerchromacommon.c` constructors + `razerkbd_driver.c` Pro handlers (master, 2026-06-22), and they match our `lighting.rs` builders byte-for-byte.

| Effect | tid | class | id | data_size | arguments[] (index:value) | colours | speed/dir clamp | scope | fw/sw |
|--------|-----|-------|----|-----------|---------------------------|---------|-----------------|-------|-------|
| none | 0x1F | 0x0F | 0x02 | 0x06 | [0]=01 [1]=05 [2]=00 | 0 | — | whole-device | FW |
| static | 0x1F | 0x0F | 0x02 | 0x09 | [0]=01 [1]=05 [2]=01 [5]=01 [6..8]=R,G,B | 1 | — | whole-device | FW |
| breath single | 0x3F | 0x0F | 0x02 | 0x09 | [0]=01 [1]=05 [2]=02 [3]=01 [5]=01 [6..8]=R,G,B | 1 | — | whole-device | FW |
| breath dual | 0x3F | 0x0F | 0x02 | 0x0C | [0]=01 [1]=05 [2]=02 [3]=02 [5]=02 [6..8]=RGB1 [9..11]=RGB2 | 2 | — | whole-device | FW |
| breath random | 0x3F | 0x0F | 0x02 | 0x06 | [0]=01 [1]=05 [2]=02 | 0 (rnd) | — | whole-device | FW |
| spectrum | 0x1F | 0x0F | 0x02 | 0x06 | [0]=01 [1]=05 [2]=03 | 0 | — | whole-device | FW |
| wave | 0x1F | 0x0F | 0x02 | 0x06 | [0]=01 [1]=05 [2]=04 [3]=dir [4]=0x28 (FIXED speed) | 0 | dir clamp 0x00..0x02 | whole-device | FW |
| reactive | 0x1F | 0x0F | 0x02 | 0x09 | [0]=01 [1]=05 [2]=05 [4]=speed [5]=01 [6..8]=R,G,B | 1 | speed clamp 0x01..0x04 | per-key trig | FW |
| starlight rnd | 0x1F | 0x0F | 0x02 | 0x06 | [0]=01 [1]=05 [2]=07 [4]=speed | 0 (rnd) | speed clamp 0x01..0x03 | whole-device | FW |
| starlight single | 0x1F | 0x0F | 0x02 | 0x09 | [0]=01 [1]=05 [2]=07 [4]=speed [5]=01 [6..8]=R,G,B | 1 | speed clamp 0x01..0x03 | whole-device | FW |
| starlight dual | 0x1F | 0x0F | 0x02 | 0x0C | [0]=01 [1]=05 [2]=07 [4]=speed [5]=02 [6..8]=RGB1 [9..11]=RGB2 | 2 | speed clamp 0x01..0x03 | whole-device | FW |
| custom (display) | 0x1F | 0x0F | 0x02 | 0x0C | [0]=00 [1]=00 [2]=08 (storage & led BOTH 0x00!) | — | — | per-key | FW |
| custom_frame up | 0x1F | 0x0F | 0x03 | 0x47 | [2]=row [3]=start_col [4]=stop_col [5..]=RGB triples | per-key | — | per-key | FW |
| brightness set | 0x1F | 0x0F | 0x04 | 0x03 | [0]=01 (VARSTORE) [1]=00 (ZERO_LED) [2]=brightness 0..255 | — | — | global scale | FW |
| brightness get | 0x1F | 0x0F | 0x84 | 0x03 | [0]=01 [1]=00 ; resp [2]=brightness | — | — | — | FW |

**Software effects** (no firmware `effect_id`; host streams custom_frame):

| Effect | mechanism | colours | param | scope | source |
|--------|-----------|---------|-------|-------|--------|
| Ripple | 0x0F/0x03 custom_frame @ ~40 ms | 1 or random | refresh_rate (s) | per-key trig | SW (daemon RippleManager) |
| Audio Meter | custom_frame stream | colour boost | — | whole-device | SW (Synapse only) |
| Fire | custom_frame stream | 0 | — | whole-device | SW (Synapse only) |

### 3.3 Verbatim constructor highlights (OpenRazer master)

```c
struct razer_rgb { u8 r; u8 g; u8 b; };   // RGB order, no swizzle

// effect_base: arg block layout
get_razer_report(0x0F, 0x02, arg_size);
arguments[0] = variable_storage;          // 0x01 VARSTORE (0x00 for custom display)
arguments[1] = led_id;                    // 0x05 BACKLIGHT_LED (0x00 for custom display)
arguments[2] = effect_id;

// wave
report = base(0x06, vs, led, 0x04);
direction = clamp(direction, 0x00, 0x02);
arguments[3] = direction;
arguments[4] = 0x28;   // Speed, lower values are faster (FIXED — OpenRazer never varies it)
// comment: "Some devices use 0x00,0x01; Others use 0x01,0x02"; "Fast Wave ... speed 0x10"

// reactive
speed = clamp(speed, 0x01, 0x04);
arguments[4] = speed; arguments[5] = 0x01; arguments[6..8] = rgb;

// starlight (all variants)
speed = clamp(speed, 0x01, 0x03);

// brightness
get_razer_report(0x0F, 0x04, 0x03);
arguments[0] = vs; arguments[1] = led; arguments[2] = brightness;

// set_custom_frame  ->  _set_custom_frame2(..., packetLength = 0x47)
get_razer_report(0x0F, 0x03, 0x47);
arguments[2] = row; arguments[3] = start_col; arguments[4] = stop_col;
memcpy(&arguments[5], rgb_data, (stop_col + 1 - start_col) * 3);
```

**Pro breath handler** (`razerkbd_driver.c:3355-3389`): for `TARTARUS_PRO`, each `case` (3 bytes→single, 6→dual, 1→random) sets `tid = 0x3F`, calls `razer_send_payload(...)`, **then** re-assigns `tid = 0x1F` and breaks. The 0x1F re-stamp is **dead code** (the packet already went out at 0x3F). Wire tid for breathing = **0x3F**.

### 3.4 Wire-captured lighting frames (ground truth)

Only three lighting command *types* actually appear in `Tartarus Initial Login.pcapng` — Synapse painted a per-key **custom frame** on login and never sent static/wave/breathing/spectrum/reactive/starlight. So the effect tables above for those six are **source-derived, not wire-verified**. Wire-verified: custom-frame display switch, set_custom_frame, brightness.

```
--- effect_custom_frame (display-mode switch), class 0x0F id 0x02, effect_id 0x08 ---
frame 125: status=00 tid=08 rem=0000 proto=00 ds=06 class=0f id=02  args=00 00 08  crc=03
frame 133: status=00 tid=0b rem=0000 proto=00 ds=06 class=0f id=02  args=00 00 08  crc=03
   -> CODE/OPENRAZER emit ds=0C; args identical [00 00 08].

--- set_custom_frame (per-key RGB row), class 0x0F id 0x03, ds=0x44 ---
frames 137,139,141,143,145,147,149,151,153,155,157,159,173,179: ds=44 class=0f id=03
  args[2]=row=00, args[3]=start=00, args[4]=stop=14, args[5..68]=21x RGB (63 bytes)
frame 137: tid=1b firstRGB=03 00 03 ... crc=5c
frame 159: tid=06 firstRGB=28 03 26 ... crc=51
frame 179: tid=08 firstRGB=2f 04 2c ... crc=5b
   -> 0x44 = 5 + 21*3 = 68 (payload-sized). CODE/OPENRAZER hardcode 0x47.

--- brightness set, class 0x0F id 0x04, ds=0x03 ---
frame 189: status=00 tid=09 rem=0000 proto=00 ds=03 class=0f id=04  args=01 00 00  crc=09
   = VARSTORE(01), ZERO_LED(00), level=00.  Matches OpenRazer + our device.rs set_brightness.
```

Relevant **non-lighting** handshake context (so these aren't mistaken for lighting): frame 119 `set_device_mode DRIVER`: `00 07 00 00 00 02 00 04 | 03 00 ... | crc=05` (class 0x00 id 0x04, args=[0x03 DRIVER, 0x00]). Plus various class 0x00 id 0x81/0x82/0x86/0x87 and class 0x00 id 0x84 reads (firmware/serial/device-mode), and class 0x03 id 0x80 / class 0x07 id 0x8b reads — all READs, out of scope.

### 3.5 Three genuine wire-vs-code divergences

1. **set_custom_frame data_size.** Wire (Synapse) = `0x44` (payload-sized: 5 + 21·3 = 68). OpenRazer and our `lighting.rs` (`CUSTOM_FRAME_PACKET_LEN`) hardcode `0x47` (71). Both evidently work on hardware (OpenRazer drives the device fine with 0x47), so the firmware is **lenient** on data_size for id 0x03 — but the wire truth is 0x44.
2. **custom-frame display-switch data_size.** Wire = `0x06`. OpenRazer + our `effect_custom_frame()` = `0x0C`. Arguments agree exactly (`[00 00 08]`); only the data_size byte differs.
3. **transaction_id.** Wire frames use a **sequential per-command counter** (0x08, 0x0b, 0x1b…0x08, 0x09) — **never** 0x1F or 0x3F. The device tolerates/ignores the tid for these commands. OpenRazer's fixed 0x1F (effects/brightness/frame) and 0x3F (breathing) come **solely from source**; in particular **no breathing frame is in the capture at all**, so 0x3F is entirely source-derived and unverified on our hardware.

Our `lighting.rs` is **correct relative to OpenRazer** (0x1F for all effects, 0x3F for the three breathing variants). The wire shows Synapse does something different (counter), but the device clearly accepts both.

---

## 4. Custom per-key frame + brightness command formats

### 4.1 Custom per-key colouring (two steps)

**(a) Upload one or more rows** — `matrix_custom_frame` → `razer_chroma_extended_matrix_set_custom_frame(row, start_col, stop_col, rgb)`:
- `class 0x0F`, `id 0x03`, `data_size 0x47` (OpenRazer/our code; **wire = 0x44**).
- `arguments[2]=row_index`, `[3]=start_col`, `[4]=stop_col`, `[5..]=` RGB triples for columns `start..=stop` inclusive.
- `row_length = (stop_col + 1 - start_col) * 3` bytes, memcpy'd at `arguments[5]`.
- Pro matrix is **1 row × 21 cols** (cols 0..=20 = 0x00..=0x14). Synapse uploaded full rows: row=0, start=0, stop=0x14, 21 RGB triples (63 bytes), at report offsets 13..76.

**(b) Switch the device to display the uploaded frame** — `matrix_effect_custom` → `effect_id 0x08`:
- `class 0x0F`, `id 0x02`, `data_size 0x0C` (our code; **wire = 0x06**), `arguments=[0x00, 0x00, 0x08]`.
- Note: storage **and** led_id are **both 0x00** here, unlike every other effect (which use VARSTORE 0x01 / BACKLIGHT_LED 0x05).

This custom-frame path is the substrate for **all** per-key colouring **and** for the software effects (Ripple / Audio / Fire) — those just stream new frames every tick.

### 4.2 Brightness

`razer_chroma_extended_matrix_brightness(VARSTORE, ZERO_LED, brightness)`:
- `class 0x0F`, `id 0x04`, `data_size 0x03`, `arguments=[0x01 (VARSTORE), 0x00 (ZERO_LED), brightness 0..255]`, tid 0x1F.
- Get = `id 0x84`, response `arguments[2]=brightness`.
- Independent global scalar; does not change effect colours. Wire-verified (frame 189). **In our code this lives in `tartarus-protocol/src/device.rs:76`, NOT `lighting.rs`.**

---

## 5. Current implementation audit — "the colours are still wrong"

End-to-end path (user picks Static red): UI `screens/lighting.rs apply()` → `store.profile.lighting.effect = Effect::Static{color}` → `ipc::set_lighting()` → `Request::SetLighting{profile:None, lighting}` over the unix socket → daemon `engine.rs set_lighting()` stores it and (only if the edited profile is active) returns `DeviceCmd::ApplyLighting(lighting)` → `pipeline.rs device.send(cmd)` → `device.rs apply_lighting()` → `effect_report(&effect)` then `device::set_brightness()` → `lighting::effect_static(rgb)` → `command.rs to_report()` → `report.rs` 90-byte serialize, crc → `transport.rs` prepends report-id 0x00 (91-byte buf), HIDIOCSFEATURE on interface-2 hidraw, SET→600 µs→GET retry handshake.

### What is verified correct — do NOT chase these

Cross-checked every builder against OpenRazer master `razerchromacommon.c` (live fetch) **and** the actual source files in this repo:

1. **RGB byte order is correct.** `effect_static`/`breathing_single` write `args[6]=r, [7]=g, [8]=b`; `set_custom_frame` memcpy's contiguous R,G,B triples. No R/G/B vs G/R/B swap anywhere. *(Confirmed in `lighting.rs:114-120`.)*
2. **effect_ids correct:** none=0x00 static=0x01 breathing=0x02 spectrum=0x03 wave=0x04 reactive=0x05 starlight=0x07 custom=0x08.
3. **data_sizes correct** (vs OpenRazer): 0x06 / 0x09 / 0x0C as tabulated; custom-mode-switch 0x0C; set_custom_frame 0x47.
4. **breathing tid 0x3F is correct** and matches the dead-code analysis.
5. **UI uses the same `tartarus_ipc::Rgb`/`Effect` types** (`pub use`, no shadow type) — no field swap in the UI.
6. **Brightness builder bytes correct** (VARSTORE, ZERO_LED, level).

**Conclusion: the protocol/serialization layer is byte-for-byte faithful to OpenRazer. The "wrong colours" cause is NOT in the bytes — it is higher in the stack or hardware-state-dependent.** A wrong *hue* would be the only symptom pointing back at byte order, and that is ruled out.

### Ranked hypotheses (each with code location + how to confirm)

**H1 (STRONGEST) — DRIVER/analog mode contention on interface 2.**
When `config.input_mode = Analog`, `main.rs` spawns **both** the device thread (`device::spawn` → `Transport::open` on iface 2) **and** the analog source, whose `AnalogReader`/`DriverModeGuard` **also** opens iface 2 and puts the device in DRIVER mode (`set_device_mode 0x03`). Two independent open fds to the same control node, with the device in DRIVER (analog) mode while lighting effects are sent on the *other* fd. This is the "two-control-opener caveat unverified live" from memory. Could manifest as wrong/no/garbled effects because (a) extended-matrix effects may render differently or be ignored in DRIVER mode, and/or (b) interleaved feature-report traffic on two fds corrupts the SET→GET handshake (`transport.rs`'s header-echo retry could match the *wrong* response).
*Where:* `main.rs:147-211` (both spawned), `device.rs:118` `Transport::open`, `analog.rs:236` `DriverModeGuard::open`, `discover.rs` `CONTROL_INTERFACE=0x02`.
*Confirm:* run the daemon in `input_mode=digital` and set Static red; if the colour is now correct, analog/DRIVER is the culprit. Also check daemon logs for "response header did not echo request (possible framing offset error)".

**H2 — Custom effect never paints per-key colours.**
`device.rs effect_report()` maps `Effect::Custom { .. }` to `lighting::effect_custom_frame()` **only** (the mode-switch, effect_id 0x08) and **never** calls `set_custom_frame()`. Grep confirms `set_custom_frame` has **zero non-comment callers** in the daemon. So selecting Custom + painting keys switches the device into custom-frame DISPLAY mode but uploads **no frame** — the keys show whatever stale/garbage frame is in the buffer (or nothing).
*Where:* `device.rs:213` (`Effect::Custom { .. } => lighting::effect_custom_frame()` — verified verbatim, with a comment marking the per-key paint as a "follow-up").
*Confirm:* select Custom, paint keys; observe the device shows stale/garbage, not the painted colours.

**H3 — UI grid (4×5 = 20 keys) vs matrix (1×21) column mismatch for Custom.**
UI `KeyId::Grid` is 0..20 (row·5+col over a 4×5 block; `GRID_EVDEV` has 20 entries) and the UI builds `Effect::Custom{frame: vec![_;21]}` indexed by grid position (`keypad.rs:300` `KeyId::Grid(g) => g as usize`). But the device matrix is 1 row × 21 columns and the physical column index of each keypad key is **unknown/unmapped**. Even if H2 were fixed, `frame[grid_index]` would not correspond to the correct hardware column, so painted colours land on the **wrong keys**.
*Where:* `keypad.rs:298-303`, `model.rs` grid mapping, `set_custom_frame` row/col semantics.
*Confirm:* paint one corner key, see a different key light.

**H4 — Brightness sent after effect, and brightness can be 0.**
`apply_lighting()` always sends effect **then** `set_brightness(state.brightness)` (`device.rs:156-157`, verified verbatim). Ordering is fine (OpenRazer also separates brightness), but if a stored profile's brightness is low/0 (slider dragged down, or a hand-written profile), colours look dim/off even with correct effect bytes. A 0/low brightness reads as "no/wrong colour."
*Where:* `device.rs:155-158`.
*Confirm:* check the active profile's `lighting.brightness` in config; set to 255.

**H5 — Spectrum is the default effect; editing a non-active profile is a no-op.**
`Effect::default() = Spectrum`, `LightingState::default` brightness=255. A fresh/unsaved profile lights spectrum (rainbow), not the user's intended static. Also `set_lighting` only pushes to the device when the edited profile **==** active profile (`engine.rs:818`) — editing a non-active profile silently does nothing to the device, which looks like "my change didn't take / wrong effect."
*Where:* `model.rs:100`, `engine.rs:818`.
*Confirm:* verify the edited profile is the active one and is persisted.

**H6 (MINOR) — Wave physical direction may be swapped.**
Protocol clamps direction 0..2; our enum sets `Right=0x00, Left=0x01` (`lighting.rs:76-77`, verified). OpenRazer's own comment says "some devices use 0x00/0x01, others 0x01/0x02" and which physical direction each yields on the Pro is hardware-unverified. A wave scrolling the wrong way is a *direction* bug, not a *colour* bug.
*Where:* `lighting.rs:72-78,125-130`, `model.rs` `WaveDirection`.

**H7 (LIKELY NOT THE BUG, for completeness) — transaction_id / data_size divergence from Synapse.**
The captured login shows Synapse using **incrementing** tids and `data_size 0x06` for the custom-frame switch — whereas we (and OpenRazer) use fixed tid 0x1F / 0x3F and `data_size 0x0C`. OpenRazer's docs say the tid is "just an echo and the device tolerates others," and our fixed-tid approach matches the upstream Linux driver, so this is almost certainly benign. It is a real wire-level divergence from the only ground-truth capture, worth keeping in mind only if H1–H5 don't pan out.

**Likelihood ranking:** H1 > H2 ≈ H3 (for Custom specifically) > H4 > H5 > H6 > H7. The single highest-value question is **whether the user is testing in Analog (DRIVER) mode** — if so, H1 is the prime suspect and is entirely hardware-unverified.

---

## 6. Open questions / what to capture next

1. **Is the user testing in Analog (DRIVER) mode?** Single biggest unknown, top suspect (H1). Need `config.input_mode` and whether the symptom reproduces in `digital` mode. *Capture:* a daemon run in each mode with the same Static-red command + a live USB trace to check for interleaved feature-report traffic on iface 2.
2. **Does the Pro render extended-matrix effects at all while in DRIVER/analog mode?** OpenRazer keeps the Pro `DRIVER_MODE=False`; sending lighting during DRIVER mode is outside any tested path. Unverified.
3. **Which symptom exactly is "wrong"?** Wrong *hue* (→ byte order, but ruled out), wrong *keys lit* (→ H2/H3 Custom), *dim/off* (→ H4), wrong *effect entirely* (→ H1/H5), wrong *direction* (→ H6). The fix differs per symptom.
4. **Wave speed range/units.** OpenRazer hardcodes 0x28 and exposes no wave-speed control, yet Synapse has a speed slider. The "Fast Wave 0x10" comment proves `arguments[4]` is a live speed parameter. *Capture:* sweep `arguments[4]` on hardware (suspected smaller = faster, frame-period tick).
5. **Reactive/Starlight speed units.** Clamps 1..4 (reactive) / 1..3 (starlight) but the physical ms each maps to is undocumented. Reactive has 4 firmware steps but Synapse historically shows 3 (short/medium/long) — the 4th's mapping is unverified. *Capture:* on-device timing per step.
6. **data_size leniency.** Device accepts both payload-sized (Synapse: 0x44 / 0x06) and fixed (OpenRazer: 0x47 / 0x0C). Untested whether 0x47 vs 0x44 ever matters (partial rows, multi-packet). *Recommendation:* matching Synapse (payload-sized) is maximally faithful, but 0x47 is known-good via OpenRazer.
7. **Breathing tid 0x3F is unverified on our hardware** — no breathing frame in the capture. If breathing misbehaves, re-capture the breathing command from Synapse first.
8. **Colour order at the LED panel.** Wire order is unambiguously RGB; whether the Pro's per-key LED controller is internally GRB (with firmware transparently reordering) is invisible at this protocol layer. If a future raw capture shows colours wrong *and* H1–H7 are excluded, suspect a per-key-controller ordering, not the protocol.
9. **Persistence.** Whether a firmware effect (e.g. static) survives a host/daemon restart on the Pro is not settled by source. `DRIVER_MODE=False` + "reverts without Synapse" suggests no, but VARSTORE (0x01) implies on-device storage intent. *Capture:* set static, kill daemon, observe.
10. **SET→GET retry under contention.** Could the handshake match a stale/wrong response when two fds interleave (`transport.rs` accepts any response whose class/id echo the request)? Plausible under H1, unconfirmed without a live trace.

---

## Sources

**OpenRazer (master, fetched 2026-06-22 via raw.githubusercontent.com):**
- `driver/razerchromacommon.c` — extended-matrix effect constructors (`effect_base`, `_none`, `_static`, `_wave`, `_starlight_*`, `_spectrum`, `_reactive`, `_breathing_*`, `_custom_frame`, `_brightness`, `_get_brightness`, `_set_custom_frame`/`_set_custom_frame2` packetLength 0x47), `struct razer_rgb` RGB order
- `driver/razerkbd_driver.c` — Tartarus Pro handlers + tids: report_index 0x02 (348); none(2240), static(3021), wave(2414), spectrum(2628), reactive(2756), starlight(3217), custom-frame(3762), set_frame(4415), brightness set(3951)/get(4125) all tid 0x1F; breathing single(3360)/dual(3373)/random(3383) tid 0x3F; probe CREATE_DEVICE_FILE 5642-5652; device_mode skip 5789-5793
- `driver/razercommon.h` — `struct razer_rgb {r,g,b}`; LED ids (VARSTORE 0x01, ZERO_LED 0x00, BACKLIGHT_LED 0x05)
- `daemon/openrazer_daemon/hardware/keyboards.py:211-231` — `class RazerTartarusPro(_RippleKeyboard)`: DRIVER_MODE, MATRIX_DIMS [1,21], METHODS; no wheel/audio/fire/profile methods
- `daemon/openrazer_daemon/misc/ripple_effect.py` — RippleManager/RippleEffectThread (software, ~40 ms via custom-frame)
- `daemon/.../dbus_services/dbus_methods/chroma_keyboard.py:604,631` — setRipple / setRippleRandomColour

**This repo — capture & docs:**
- `Tartarus Initial Login.pcapng` — Synapse login; lighting frames 125/133 (custom switch), 137-179 (set_custom_frame), 189 (brightness); device-mode 119
- `docs/research/analog-set.tsv` — decoded TSV, matches pcapng byte-for-byte
- `docs/research/08-analog-handshake.md` — handshake notes
- `docs/research/02-tartarus-pro-device.md` — command table, tids, matrix 1×21 (in-repo transcription; two doc-accuracy nits corrected here: breath send is in-case not a separate case group; Pro custom-frame uses the `_set_custom_frame` wrapper which hardcodes 0x47, byte-identical result)
- `docs/research/07-synapse-ux.md` — Synapse 3 Master Guide, 9 Quick Effects incl. Audio Meter/Ripple/Fire

**This repo — code:**
- `crates/tartarus-protocol/src/lighting.rs` — effect builders, set_custom_frame, `CUSTOM_FRAME_PACKET_LEN=0x47`, `effect_custom_frame` ds=0x0C, `WaveDirection { Right=0x00, Left=0x01 }`, RGB order; matches OpenRazer byte-for-byte
- `crates/tartarus-protocol/src/command.rs` — TransactionId (Lighting=0x1F / Breathing=0x3F / Standard=0xFF), to_report
- `crates/tartarus-protocol/src/report.rs` — 90-byte layout, crc XOR(2..=87)
- `crates/tartarus-protocol/src/device.rs:76` — set_brightness (0x0F/0x04, ds 0x03, [VARSTORE, ZERO_LED, level])
- `crates/tartarus-ipc/src/model.rs` — Effect enum, Rgb, LightingState defaults (Effect::default()=Spectrum, brightness=255), WaveDirection
- `crates/tartarus-daemon/src/device.rs` — effect_report mapping (`Effect::Custom => effect_custom_frame()` only, line 213), apply_lighting effect-then-brightness (155-157)
- `crates/tartarus-daemon/src/engine.rs:818` — set_lighting active-only gate, active_lighting_cmd
- `crates/tartarus-daemon/src/pipeline.rs` — startup apply, device.send
- `crates/tartarus-daemon/src/main.rs:147-211` — analog vs digital: device thread + DriverModeGuard both on iface 2
- `crates/tartarus-hid/src/transport.rs` — HIDIOCSFEATURE iface 2, SET→GET header-echo retry
- `crates/tartarus-hid/src/analog.rs:236` — DriverModeGuard opens control iface 2, DRIVER mode
- `crates/tartarus-hid/src/discover.rs` — CONTROL_INTERFACE=0x02, INPUT_INTERFACE=0x01
- `crates/tartarus-ui/src/screens/lighting.rs` — apply path, default_effect, Custom paint
- `crates/tartarus-ui/src/components/keypad.rs:298-303` — grid 4×5=20 → frame index; Custom preview
- `crates/tartarus-ui/src/model.rs` — KeyId::Grid 0..20, GRID_EVDEV[20], pub use IPC Effect/Rgb

**External (Synapse UX semantics):**
- Razer support "What are Chroma effects" (mysupport.razer.com a_id/1266) — effect descriptions; page JS-rendered, via WebSearch summary
- Razer Insider — Wave setup (insider.razer.com/.../60701), Chroma Studio Reactive duration (.../72119) — Synapse-side speed/duration/direction UI semantics
