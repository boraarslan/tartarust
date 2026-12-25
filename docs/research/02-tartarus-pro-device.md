# Razer Tartarus Pro (USB PID 0x0244) — OpenRazer device definition

Source: `github.com/openrazer/openrazer` at commit `685290bb0128dc0b063c524b55f76f4091da9b15` (2026-06-12).
All line numbers below refer to that commit. Files:

- Driver: `driver/razerkbd_driver.c`, header `driver/razerkbd_driver.h`
- Report constructors: `driver/razerchromacommon.c` / `.h`
- USB transport + constants: `driver/razercommon.c` / `.h`
- udev: `install_files/udev/99-razer.rules`
- fake driver fixture: `pylib/openrazer/_fake_driver/razertartaruspro.cfg`
- daemon hardware def: `daemon/openrazer_daemon/hardware/keyboards.py`

PID define: `driver/razerkbd_driver.h:61` →
`#define USB_DEVICE_ID_RAZER_TARTARUS_PRO 0x0244`. VID = `0x1532`.

> ## Correction to the task's reference PID
> The task says "Tartarus V2 = 0x0208." That is **wrong** in OpenRazer's naming.
> - `0x0208` = **Tartarus *Chroma*** (`razerkbd_driver.h:26` `USB_DEVICE_ID_RAZER_TARTARUS_CHROMA`; `keyboards.py:143` class `RazerTartarusChroma`). Chroma is a non-matrix device (3 fixed zones, RGB profile LEDs).
> - **Tartarus V2 = `0x022B`** (`razerkbd_driver.h:45` `USB_DEVICE_ID_RAZER_TARTARUS_V2`; `keyboards.py:166-176` class `RazerTartarusV2`, `MATRIX_DIMS = [4, 6]`).
> Comparisons below use the correct V2 (`0x022B`). 0x0208 (Chroma) is noted where useful.

---

## (1) transaction_id for 0x0244 — **0x1F**

The Tartarus Pro's per-device transaction id is **`0x1F`**. It is set explicitly on every
lighting/brightness request in each effect handler (the driver sets `request.transaction_id.id`
right before `razer_send_payload`). Quotes:

| Command | Line | Code |
|---|---|---|
| set_device_mode (internal helper) | `razerkbd_driver.c:530-531` | `case USB_DEVICE_ID_RAZER_TARTARUS_PRO:` → `request.transaction_id.id = 0x1F;` |
| macro_led_effect | `1717,1731` | `request.transaction_id.id = 0x1F;` |
| matrix_effect_none | `2215,2240` | `request.transaction_id.id = 0x1F;` |
| matrix_effect_wave | `2393,2414` | `request.transaction_id.id = 0x1F;` |
| matrix_effect_spectrum | `2611-2612` | `request = razer_chroma_extended_matrix_effect_spectrum(VARSTORE, BACKLIGHT_LED);` `request.transaction_id.id = 0x1F;` |
| matrix_effect_reactive | `2734,2757` | `request.transaction_id.id = 0x1F;` |
| matrix_effect_static | `3007,3021` | `request.transaction_id.id = 0x1F;` |
| matrix_effect_starlight (×3) | `3199-3214` | `request.transaction_id.id = 0x1F;` (random/single/dual) |
| matrix_effect_custom (mode) | `3740,3762` | `request.transaction_id.id = 0x1F;` |
| matrix_brightness (set) | `3934,3936` | `request.transaction_id.id = 0x1F;` |
| matrix_brightness (get) | `4108,4110` | `request.transaction_id.id = 0x1F;` |
| matrix_custom_frame (per-row) | `4391,4416` | `request.transaction_id.id = 0x1F;` |

### Three documented exceptions (do NOT use 0x1F here)

1. **0xFF — device-agnostic standard commands.** These are hardcoded `0xFF` regardless of model:
   - `get_serial`: `razerkbd_driver.c:2142-2143` → `request.transaction_id.id = 0xFF;`
   - `get_firmware_version`: `2168-2169` → `0xFF`
   - `device_mode` sysfs **write**: `4292-4293` → `0xFF`
   - `device_mode` sysfs **read**: `4314-4315` → `0xFF`

2. **0x3F — breathing effect.** The Tartarus Pro breath branch (`razerkbd_driver.c:3355-3389`)
   sends each sub-mode **inline** with `transaction_id.id = 0x3F`, then assigns `0x1F` and `break`s
   **without sending again**. The breath function returns `count` immediately after the switch
   (the `razer_send_payload` calls further down at ~3588/3596/3604 belong to a *different* case
   group, BlackWidow Chroma). **Net effect: Tartarus Pro breathing transmits a single packet with
   transaction_id `0x3F`; the `0x1F` line (e.g. `3364`) is dead code.** Example (single colour, count==3):
   ```c
   request = razer_chroma_extended_matrix_effect_breathing_single(VARSTORE, BACKLIGHT_LED, ...);
   request.transaction_id.id = 0x3F;          // 3360 — actually sent
   err = razer_send_payload(device, &request, &response);  // 3361
   ...
   request.transaction_id.id = 0x1F;          // 3364 — never transmitted
   break;                                     // 3365
   ```

3. **set_device_mode at probe time is SKIPPED for the Pro.** `razer_set_device_mode()` would use
   `0x1F` for the Pro (`530-531`), but probe explicitly excludes it:
   `razerkbd_driver.c:5789-5794`:
   ```c
   // Tartarus Pro resets when it receives this command
   if (usb_dev->descriptor.idProduct != USB_DEVICE_ID_RAZER_TARTARUS_PRO) {
       err = razer_set_device_mode(dev, 0x00, 0x00);
   ```
   The daemon class also sets `DRIVER_MODE = False` (`keyboards.py:216`). **Gotcha for a
   reimplementation: do not send set_device_mode(0x00,0x00) to this device — it resets the device.**

---

## (2) USB interface index for control feature reports — **interface 2 (0x02)**

`razer_get_report_params()` (`razerkbd_driver.c:347-352`):
```c
case USB_DEVICE_ID_RAZER_TARTARUS_PRO:
    *report_index = 0x02;
    *response_index = 0x02;
    *wait = RAZER_BLACKWIDOW_CHROMA_WAIT_US;
    break;
```
`report_index`/`response_index` become the USB control transfer **wIndex** (the interface number).
The transfer itself is a HID class request to the interface — `razer_send_control_msg`
(`razercommon.c:20-35`):
```c
ret = usb_control_msg_send(usb_dev, 0,
    HID_REQ_SET_REPORT,                                 // bRequest 0x09
    USB_TYPE_CLASS | USB_RECIP_INTERFACE | USB_DIR_OUT, // bmRequestType 0x21
    0x300,                                              // wValue: report type 0x03 (Feature), report id 0x00
    index,                                              // wIndex = report_index = 0x02
    data, size, USB_CTRL_SET_TIMEOUT, GFP_KERNEL);
```
Response read uses `HID_REQ_GET_REPORT` / `USB_RECIP_INTERFACE | USB_DIR_IN`, wValue `0x300`,
wIndex = `response_index` = `0x02` (`razercommon.c:78-87`).

**So: SET_REPORT/GET_REPORT (Feature, report id 0) on USB interface 2.** Note the wait constant is
`RAZER_BLACKWIDOW_CHROMA_WAIT_US`.

---

## (3) LED matrix, effects/zones, backlight LED id

### Matrix dimensions — **1 row × 21 columns**
`daemon/.../hardware/keyboards.py:223` → `MATRIX_DIMS = [1, 21]` (rows, cols), `HAS_MATRIX = True`.
(Compare Tartarus V2 0x022B: `[4, 6]`, `keyboards.py:176`. Tartarus Chroma 0x0208: no matrix.)

### Backlight LED id — **BACKLIGHT_LED = 0x05**
All extended-matrix effect setters target `BACKLIGHT_LED`. Brightness set/get use `ZERO_LED`.
LED id constants (`razercommon.h:33-57`):
`NOSTORE 0x00`, `VARSTORE 0x01`; `ZERO_LED 0x00`, `BACKLIGHT_LED 0x05`, `MACRO_LED 0x07`, `GAME_LED 0x08`.

### Supported lighting effects (from probe `CREATE_DEVICE_FILE`, `razerkbd_driver.c:5642-5652`)
The Pro creates exactly these sysfs lighting files:

| sysfs file | supported | notes |
|---|---|---|
| `matrix_effect_none` | yes | 5651 |
| `matrix_effect_static` | yes | 5649 |
| `matrix_effect_breath` | yes | 5650 — single (3B) / dual (6B) / random (1B); see breath note (tid 0x3F) |
| `matrix_effect_spectrum` | yes | 5648 |
| `matrix_effect_wave` | yes | 5646 |
| `matrix_effect_reactive` | yes | 5644 |
| `matrix_effect_starlight` | yes | 5647 — random (1B) / single (4B) / dual (7B) |
| `matrix_effect_custom` | yes | 5643 — switch to custom-frame display mode |
| `matrix_custom_frame` | yes | 5645 — upload per-row RGB |
| ripple / ripple_random | yes (daemon-side software effect) | `keyboards.py:229` `set_ripple_effect`, `set_ripple_effect_random_colour` |

Brightness: `matrix_brightness` (rw) — fake driver `razertartaruspro.cfg` lists `rw,matrix_brightness,0`.

**Effects NOT present on the Pro** (present on V2 0x022B but absent here): `game_led_state`
(the Pro is not in the game_led case lists at `razerkbd_driver.c:897/996`), keypad profile-LED
RGB methods, keypad macro mode/effect, onboard memory. The Pro is in the `macro_led_effect`
handler case (`1717`) but probe does **not** create `dev_attr_macro_led_effect` /
`dev_attr_macro_led_state` for it (only the matrix files at 5643-5651), so those are effectively
not exposed.

Daemon-exposed METHODS for the Pro (`keyboards.py:225-229`):
`get_device_type_keypad, set_static_effect, set_spectrum_effect, set_reactive_effect,
set_none_effect, set_breath_random_effect, set_breath_single_effect, set_breath_dual_effect,
set_custom_effect, set_key_row, set_wave_effect, set_starlight_random_effect,
set_starlight_single_effect, set_starlight_dual_effect, set_ripple_effect,
set_ripple_effect_random_colour, get_brightness, set_brightness`.
(No keypad profile-LED / macro-mode / game-mode / onboard methods — unlike V2.)

---

## (4) Command table for 0x0244

Wire frame = `struct razer_report` (`razercommon.h:124-135`, 90 bytes total):

```
byte 0      status            (0x00 on request)
byte 1      transaction_id    (0x1F for Pro lighting; 0x3F breath; 0xFF serial/fw/device_mode)
byte 2-3    remaining_packets (BE, 0x0000)
byte 4      protocol_type     (0x00)
byte 5      data_size         (= arg_size below)
byte 6      command_class
byte 7      command_id        (bit7=direction: get=0x80|id)
byte 8..87  arguments[80]
byte 88     crc               (XOR of bytes 2..87, razer_calculate_crc)
byte 89     reserved          (0x00)
```
`get_razer_report(command_class, command_id, data_size)` populates bytes 5/6/7
(`razercommon.c:129-143`); `transaction_id` starts 0x00 and is overwritten by the handler.

Legend: VARSTORE=0x01, NOSTORE=0x00, BACKLIGHT_LED=0x05, ZERO_LED=0x00, MACRO_LED=0x07.
"data_size" is the `data_size` header byte. Constructors are in `razerchromacommon.c`.

| Command | tid | class | id | data_size | arguments[] layout | constructor (file:line) |
|---|---|---|---|---|---|---|
| **get_firmware_version** | 0xFF | 0x00 | 0x81 | 0x02 | (none; response: arg[0]=major, arg[1]=minor) | `razer_chroma_standard_get_firmware_version` cc.c:67 / kbd 2168 |
| **get_serial** | 0xFF | 0x00 | 0x82 | 0x16 | (none; response: arg[0..21]=ASCII serial, 22 bytes) | `razer_chroma_standard_get_serial` cc.c:59 / kbd 2142 |
| **get_device_mode** | 0xFF | 0x00 | 0x84 | 0x02 | (none; response: arg[0]=mode, arg[1]=param) | `razer_chroma_standard_get_device_mode` cc.c:51 / kbd 4314 |
| **set_device_mode** | 0xFF (sysfs) / 0x1F (internal helper, but SKIPPED on Pro) | 0x00 | 0x04 | 0x02 | arg[0]=mode (0x00 normal / 0x03 driver; 0x02 blocked→0x00), arg[1]=param (forced 0x00) | `razer_chroma_standard_set_device_mode` cc.c:25 / kbd 4292 (sysfs), 501/530 (helper) |
| **set_brightness** | 0x1F | 0x0F | 0x04 | 0x03 | arg[0]=VARSTORE(0x01), arg[1]=ZERO_LED(0x00), arg[2]=brightness(0-255) | `razer_chroma_extended_matrix_brightness` cc.c:714 / kbd 3935 |
| **get_brightness** | 0x1F | 0x0F | 0x84 | 0x03 | arg[0]=VARSTORE, arg[1]=ZERO_LED; response arg[2]=brightness | `razer_chroma_extended_matrix_get_brightness` cc.c:731 / kbd 4109 |
| **effect: none** | 0x1F | 0x0F | 0x02 | 0x06 | arg[0]=VARSTORE, arg[1]=BACKLIGHT_LED(0x05), arg[2]=effect 0x00 | `..._effect_none`→`_effect_base(0x06,...,0x00)` cc.c:498,481 / kbd 2239 |
| **effect: static** | 0x1F | 0x0F | 0x02 | 0x09 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x01, arg[5]=0x01, arg[6..8]=R,G,B | `..._effect_static`→`_base(0x09,...,0x01)` cc.c:511 / kbd 3020 |
| **effect: spectrum** | 0x1F | 0x0F | 0x02 | 0x06 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x03 | `..._effect_spectrum`→`_base(0x06,...,0x03)` cc.c:605 / kbd 2611 |
| **effect: wave** | 0x1F | 0x0F | 0x02 | 0x06 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x04, arg[3]=direction(clamp 0-2), arg[4]=0x28 (speed) | `..._effect_wave`→`_base(0x06,...,0x04)` cc.c:531 / kbd 2413 |
| **effect: reactive** | 0x1F | 0x0F | 0x02 | 0x09 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x05, arg[4]=speed(clamp 1-4), arg[5]=0x01, arg[6..8]=R,G,B | `..._effect_reactive`→`_base(0x09,...,0x05)` cc.c:639 / kbd 2756 |
| **effect: breath single** | **0x3F** | 0x0F | 0x02 | 0x09 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x02, arg[3]=0x01, arg[5]=0x01, arg[6..8]=R,G,B | `..._effect_breathing_single`→`_base(0x09,...,0x02)` cc.c:667 / kbd 3359 |
| **effect: breath dual** | **0x3F** | 0x0F | 0x02 | 0x0C | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x02, arg[3]=0x02, arg[5]=0x02, arg[6..8]=R1G1B1, arg[9..11]=R2G2B2 | `..._effect_breathing_dual`→`_base(0x0C,...,0x02)` cc.c:680 / kbd 3368 |
| **effect: breath random** | **0x3F** | 0x0F | 0x02 | 0x06 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x02 | `..._effect_breathing_random`→`_base(0x06,...,0x02)` cc.c:662 / kbd 3377 |
| **effect: starlight random** | 0x1F | 0x0F | 0x02 | 0x06 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x07, arg[4]=speed(clamp 1-3) | `..._starlight_random`→`_base(0x06,...,0x07)` cc.c:558 / kbd 3213 |
| **effect: starlight single** | 0x1F | 0x0F | 0x02 | 0x09 | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x07, arg[4]=speed(1-3), arg[5]=0x01, arg[6..8]=R,G,B | `..._starlight_single`→`_base(0x09,...,0x07)` cc.c:567 / kbd 3207 |
| **effect: starlight dual** | 0x1F | 0x0F | 0x02 | 0x0C | arg[0]=VARSTORE, arg[1]=0x05, arg[2]=effect 0x07, arg[4]=speed(1-3), arg[5]=0x02, arg[6..8]=R1G1B1, arg[9..11]=R2G2B2 | `..._starlight_dual`→`_base(0x0C,...,0x07)` cc.c:581 / kbd 3201 |
| **effect: custom (mode switch)** | 0x1F | 0x0F | 0x02 | 0x0C | arg[0]=0x00, arg[1]=0x00, arg[2]=effect 0x08 (display the uploaded frame) | `..._effect_custom_frame`→`_base(0x0C,0x00,0x00,0x08)` cc.c:703 / kbd 3761 |
| **matrix_set_custom_frame** | 0x1F | 0x0F | 0x03 | **0x47** | arg[0]=0x00, arg[1]=0x00, arg[2]=row_index, arg[3]=start_col, arg[4]=stop_col, arg[5..]=RGB triples (`(stop_col+1-start_col)*3` bytes) | `..._set_custom_frame`→`..._set_custom_frame2(...,0x47)` cc.c:746,751 / kbd 4415 |
| **macro_led_effect** (handler exists, file not exposed) | 0x1F | 0x03 | 0x02 | 0x03 | arg[0]=NOSTORE(0x00), arg[1]=MACRO_LED(0x07), arg[2]=effect(clamp 0-5) | `razer_chroma_standard_set_led_effect` cc.c:148 / kbd 1730 |

Notes on `matrix_set_custom_frame`:
- `data_size` is forced to **0x47 (71)** for the Pro path (the `packetLength` arg in
  `razer_chroma_extended_matrix_set_custom_frame2`, `razerchromacommon.c:751-766`), not the
  natural `row_length+5`.
- The sysfs write parses repeated `[row_id, start_col, stop_col, RGB...]` records
  (`razerkbd_driver.c:4344-4366`), issuing one report per row.
- The Pro sends with a response (`want_response` stays true), unlike BlackWidow V4 which sets
  `want_response = false` (`4419-4424`).

### effect_base argument note
For all extended-matrix effects (class 0x0F, id 0x02), `razer_chroma_extended_matrix_effect_base`
(`razerchromacommon.c:481-490`) writes arg[0]=variable_storage, arg[1]=led_id, arg[2]=effect_id;
the `arg_size` parameter (1st arg) becomes the `data_size` header byte and varies per effect as
shown in the table.

### Keypad / profile / onboard-memory commands
**None exposed for the Tartarus Pro.** The daemon `RazerTartarusPro` METHODS list
(`keyboards.py:225-229`) contains no `keypad_*`, no `*_macro_mode`/`*_macro_effect`, no
`*_profile_led_*`, and no onboard-memory methods. (Those exist on Tartarus V2 0x022B —
`keyboards.py:178-195` — but not on the Pro.) `get_device_type_keypad` is the only keypad-style
method, and it just reports the device type string ("keypad").

---

## udev
`install_files/udev/99-razer.rules:13` — `0244` is included in the big
`ATTRS{idProduct}=="...|0243|0244|0245|..."` match list that binds the driver/permissions
(VID 1532). No Pro-specific rule; it shares the common keyboard/keypad rule.

## fake-driver fixture (sysfs contract)
`pylib/openrazer/_fake_driver/razertartaruspro.cfg`:
`dir_name = 0003:1532:0244.0001`, name "Razer Tartarus Pro", `device_serial XX0000000244`,
`firmware_version v1.0`, `kbd_layout 01`, `rw,matrix_brightness,0`, plus
`matrix_custom_frame`, `matrix_effect_breath/custom/none/reactive/spectrum/starlight/static/wave`,
and `rw,device_mode,0x0000`. This matches the probe-created files in (3).
