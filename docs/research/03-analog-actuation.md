# 03 — Analog Actuation: Gating Feasibility Research

**Question:** Is the USB protocol to CONFIGURE analog actuation (adjustable
actuation point + second/dual-step actuation) and/or to READ analog pressure
values on the Razer Tartarus Pro (USB ID `1532:0244`) documented or
reverse-engineered anywhere?

**Date:** 2026-06-21

---

## VERDICT: (b) PARTIALLY KNOWN

The protocol is **partially known**, not fully documented and not fully unknown.

Two separable capabilities, with different evidence levels:

1. **Reading analog/pressure values** — *largely solved / demonstrated.* The
   device, when switched into "driver mode," streams a separate HID report
   carrying a per-key analog value (`0x00`–`0xFF`). This was working in a
   proof-of-concept fork for the Tartarus Pro and is the documented mechanism
   for the sibling Huntsman V2 Analog. See "Reading analog values" below.

2. **Configuring the actuation point + second actuation (dual-function)** —
   *partially reverse-engineered, observationally, but never implemented or
   verified upstream.* The command structure is documented in a single
   OpenRazer issue (the field layout including "Actuation point" and "Release
   point" under Command Class `0x02` / Command ID `0x12` for analog keyboards),
   but it is an observation report, not a tested spec, was never merged, and was
   not confirmed against the Tartarus Pro specifically. No byte-exact, validated
   configuration sequence for the Tartarus Pro's actuation point is published
   anywhere I could find.

So: the **read** path is in good shape; the **configure-actuation** path is the
real gap. It is partially mapped (we know the command class/ID and the field
order), but there is no complete, byte-exact, verified spec or working code for
the Tartarus Pro. That last mile requires our own capture.

---

## Device identity and feature recap

- Razer Tartarus Pro, USB VID:PID `1532:0244` (the "0x0244" in the brief).
- Razer Analog Optical Switches: an IR beam through a triangular stem opening;
  a photosensor reads throughput → analog depth signal. Adjustable actuation
  ~1.5–3.6 mm (switch range quoted up to 0.1–4.0 mm); supports a **Primary** and
  a **Secondary** actuation point ("dual-function" / "second function" — one
  event on partial press, another on full press). All configured in Synapse.
  - Sources:
    - https://www.razer.com/gaming-keypads/razer-tartarus-pro
    - https://www.razer.com/technology/razer-analog-optical-switch
    - https://www.razer.com/blog/understanding-razer-switches
    - https://mysupport.razer.com/app/answers/detail/a_id/3622/~/razer-tartarus-pro-|-rz07-03110-support-&-faqs

---

## What OpenRazer actually supports for the Tartarus Pro

OpenRazer support for the Tartarus Pro was added by **PR #1577**
("Adds support for the Tartarus Pro (1532:0244)", closing issue #1039). The
merged support is **basic device recognition + RGB/lighting only**. The analog
actuation feature was deliberately *not* part of the upstreamed support.

- https://github.com/openrazer/openrazer/pull/1577
- https://github.com/openrazer/openrazer/issues/1039
- https://github.com/openrazer/openrazer/issues/2475 (duplicate "Support for
  Razer Tartarus Pro")

Critically, in PR #1577 a contributor (`kirill9617`, comment dated 2021-12-10)
reported a **working proof-of-concept of the analog path**, with limitations:

> "I managed to get it working, but with some limitations.
> 1. In driver mode device sends array of analog values. Now I just translate
>    `06...` raw_events to matching `01...`. At this point keymapping and
>    threshold level is hardcoded in driver.
> 2. Profile LEDs are now set together as one RGB led (0xb), but I have no idea
>    how to read its value."
> — https://github.com/openrazer/openrazer/pull/1577#issuecomment-991132396

This tells us two concrete things about the Tartarus Pro specifically:
- Putting the device in **driver mode** makes it emit a distinct report
  (prefix `06...`) that is an **array of analog values** (one per key).
- That PoC only translated those analog values into normal keypresses at a
  **hardcoded threshold** — i.e. it *read* analog and *faked* actuation in
  software; it did **not** program the hardware actuation point. The hardware
  actuation/second-actuation configuration command was not implemented.

This PoC was never merged. So upstream OpenRazer has **no** analog read or
analog-actuation-config support for the Tartarus Pro today.

---

## READING analog values — is there a separate HID INPUT report?

> **Update (see "Hardware recon" below):** a live report-descriptor dump shows
> analog-shaped INPUT reports (IDs 0x04/0x05/0x06, 23×0..255 bytes) **are
> declared on interface 1 in default mode** — so the "not exposed in default
> mode" claim below is only half right: the *declaration* is present; whether
> the device *emits* live pressure without a driver-mode switch is unconfirmed
> and has a free, read-only test (keypress capture on the interface-1 hidraw).

**The prior published evidence said: yes, but it requires switching the device
into "driver mode" first; it is not exposed in the default (HID keyboard)
mode.**

The canonical reference is the Huntsman V2 Analog work, which uses the same
Razer analog-optical architecture:

- **Issue #1579** ("Analog key input support for Huntsman V2 Analog", z3ntu,
  2021-08-15):
  > "Switch the device to driver mode and handle the custom events there. We get
  > a value between `0x00` and `0xFF` for each key depending on how far it is
  > pressed. This needs to be either converted to normal keypresses on an either
  > predefined value, or user configurable through sysfs. Not sure if it is
  > wanted to pass the values as-is to user space ... analog keyboards are
  > probably too niche for that at the moment."
  > — https://github.com/openrazer/openrazer/issues/1579
- Base Huntsman V2 Analog (non-analog) support: PR #1554
  (https://github.com/openrazer/openrazer/pull/1554/files) and issue #1458
  (https://github.com/openrazer/openrazer/issues/1458). Analog input itself
  (#1579) was left open / not implemented.

Mechanism (consistent across #1579 and the Tartarus Pro PoC in #1577):
- Default mode: device behaves as a normal HID keyboard (no analog).
- After a vendor command puts it in **driver mode**, the device sends a custom
  report — the Tartarus Pro PoC describes a `06...`-prefixed raw event carrying
  the analog array; Huntsman describes one `0x00`–`0xFF` byte per key.
- This is delivered on the interrupt-IN endpoint, i.e. readable from userspace
  via **hidraw** once driver mode is enabled (kernel hidraw docs:
  https://docs.kernel.org/hid/hidraw.html).

So we *can* read analog/pressure directly, but it is **not** independent of
config: you must issue the driver-mode/device-mode vendor command first. There
is no evidence of a default-mode separate report-ID that exposes pressure
without that mode switch. The exact driver-mode command and the exact byte
layout of the `06...` analog report for the Tartarus Pro are **not published
byte-exact** — they are described but not specified, so we'd want to confirm via
our own capture / by reading the existing PoC code.

---

## CONFIGURING actuation point + second actuation — what's known

The most concrete public reference is **Issue #2031** ("Support
remapping/binding of keys", meeuw, 2023-02-28). This is the key document and
the strongest evidence that the *configuration* protocol is partially
reverse-engineered:

> "There seem to be two different commands for analog and non analog keyboards.
> **Command Class `0x02` / Command ID `0x12` is for analog keyboards**.
> Command Class `0x02` / Command ID `0x0d` is for non analog keyboards.
> After this the following values are used:
> - on-board memory slot (white/active = 1, red = 2, green = 3, blue = 4,
>   cyan = 5)
> - Razer key identifier
> - Fn / Hypershift flag
> - **Actuation point**
> - **Release point**
> - Type (0 = disable, 1=mouse, 2=keyboard, 10=multimedia, 11=doubleclick,
>   12=fn)
> - Parameter length
> After this the specific parameters depending on the type must be supplied,
> this will contain what event should be sent."
> — https://github.com/openrazer/openrazer/issues/2031

What this gives us:
- The **command class/ID** that carries per-key analog configuration
  (`0x02`/`0x12`), embedded in the standard 90-byte Razer report.
- The **field order**, including an "Actuation point" and a "Release point" byte
  — i.e. the per-key actuation depth is set as part of the key-binding command,
  and the "second actuation / dual-function" is expressed via the binding type
  (the partial vs full press maps to the dual binding model) plus the actuation
  point value.

What this does **not** give us (the gap that makes the verdict (b) not (a)):
- No byte-exact example payload, no scaling/units for the actuation/release
  bytes (mm → byte value mapping unknown), no confirmation of the report's
  fixed header (start byte / transaction id / data-size / command-class /
  command-id ordering) for *this* command.
- Not confirmed against the **Tartarus Pro** specifically (the report is generic
  to "new Razer analog keyboards" — likely Huntsman-family observation).
- Never implemented in OpenRazer (maintainer response was effectively "is this
  in scope / how to expose via sysfs" — left open).

Supporting protocol-structure background (generic Razer report framing, useful
for interpreting `0x02`/`0x12`): the OpenRazer "Unknown commands" wiki and the
`razer.lua` Wireshark dissector.
- https://github.com/openrazer/openrazer/wiki/Unknown-commands
- https://github.com/openrazer/openrazer/blob/master/scripts/wireshark/razer.lua

---

## Other tools / forks checked (all negative for analog actuation config)

- **OpenRGB** — issue #913 content confirmed (a bare "will the Tartarus Pro be
  supported?" request, RGB context). #2317 known only from search-result title.
  OpenRGB is an RGB-scope project by nature; no analog-actuation handling.
  - https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/913
  - https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/2317 (title only)
- **Drayux/Tartarus** — kernel driver for the Tartarus **V2** (mechanical/
  membrane, *non-analog*). Recreates Synapse-like profiles/macros/lighting for
  V2; **does not** cover the Pro or any analog feature.
  - https://github.com/Drayux/Tartarus
- **spipm/Razer-USB-tartarus** (page content confirmed) — userspace tool for the
  Tartarus **Chroma** (older, non-analog). Not relevant to analog actuation.
  - https://github.com/spipm/Razer-USB-tartarus
- **razercfg (mbuesch/razer)** (HACKING.md content confirmed) — older Razer
  config project; HACKING.md is a generic RE method writeup, no Tartarus Pro
  analog content.
  - https://github.com/mbuesch/razer/blob/master/HACKING.md
- **polychromatic** — front-end over OpenRazer; architecturally it inherits
  OpenRazer's capabilities only, so RGB-only for the Tartarus Pro and no
  independent analog support. (Page not fetched; claim is from project
  architecture, not page content.)
  - https://docs.polychromatic.app/openrazer/
- **Arch Wiki Razer peripherals** — per search result, confirms no official
  Linux drivers and points to OpenRazer/razercfg; no analog-actuation specifics.
  (Title/snippet only, page not fetched.)
  - https://wiki.archlinux.org/title/Razer_peripherals
- razer-cli / librazer / rzctl: no published Tartarus Pro analog-actuation
  configuration found.

No public Wireshark/usbmon `.pcapng` capture of Synapse setting the Tartarus
Pro actuation point was found anywhere (GitHub, gists, reddit r/razer,
r/linux_gaming, RE blogs). The brief's `0x0244` search surfaces only the
device-support issues above, not a capture.

---

## CONCRETE PATH to fully obtain the configuration protocol

Because this is verdict (b), here is the exact route to close the gap. This is
the standard OpenRazer RE workflow
(https://github.com/openrazer/openrazer/wiki/Reverse-Engineering-USB-Protocol),
specialized to the actuation feature.

### Setup
1. Host (Linux): add user to `wireshark` group, grant dumpcap caps:
   - `sudo gpasswd -a $USER wireshark`
   - `sudo setcap 'CAP_NET_RAW+eip CAP_NET_ADMIN+eip CAP_DAC_OVERRIDE+eip' /usr/bin/dumpcap`
   - `sudo modprobe usbmon`
   - `sudo setfacl -m u:$USER:r /dev/usbmon*`
2. `lsusb` → find the Tartarus Pro (`1532:0244`); note its **bus** number.
   Pick the matching `usbmon` interface in Wireshark (interface number == bus).
3. Windows guest in a hypervisor that can pass through USB:
   - VirtualBox + Extension Pack (add user to `vboxusers`), **or** KVM/QEMU via
     virt-manager. Install Razer **Synapse 3** in the guest.
   - Pass the Tartarus Pro through to the guest. Use a *separate* keyboard so
     guest input doesn't pollute the capture.
   - Save captures as **`.pcapng`** (not `.pcap`).

### Capture plan (diff-driven — this is what actually isolates the bytes)
Capture one action per recording, clearing Wireshark between each, so a diff of
the host→device packets isolates exactly the changed byte(s):

1. **Baseline / mode**: open Synapse, let it init the device. Note the init /
   "driver mode" or "device mode" command(s) it sends.
2. **Primary actuation sweep**: pick ONE key. Set its actuation point to the
   minimum (e.g. 1.5 mm), apply. Stop, save. Repeat at a couple of
   intermediate values and the max (3.6 mm), each as its own capture.
   - Diff these → find the command (expect Command Class `0x02` /
     Command ID `0x12`) and the **single byte** that changes with the actuation
     value. This yields the **mm → byte scaling**.
3. **Release point**: where Synapse exposes it, sweep similarly to map the
   "Release point" byte.
4. **Second / dual-function actuation**: enable the secondary actuation /
   dual-function on the same key; set the second actuation depth; bind a second
   action. Capture before/after. Diff → identify how the second actuation point
   and its bound action are encoded (likely the same `0x02/0x12` command, with
   the `Type`/parameter fields from issue #2031, or a second entry).
5. **Per-key vs global**: change a *different* key to confirm the "Razer key
   identifier" byte position, and toggle the on-board profile/memory slot to
   confirm the "memory slot" byte (1–5 per issue #2031).
6. **Analog read report**: with the device in driver mode, capture the
   **device→host** interrupt-IN reports while slowly pressing a key. Confirm the
   `06...`-prefixed report and the `0x00–0xFF` per-key analog byte layout
   (cross-check against PR #1577's PoC and issue #1579). This validates the
   direct-read path and the report ID/offset to read from hidraw.

### What to record / deliver from the capture
- The fixed 90-byte Razer report header for the actuation command: start byte,
  transaction id, remaining/protocol bytes, command class (`0x02`), command id
  (`0x12`), data-size, then the issue-#2031 field block.
- The exact byte offsets + value tables for: actuation point, release point,
  second-actuation point, key identifier, profile/memory slot, type, params.
- The driver-mode enable command and the analog input report layout (report id,
  per-key byte offsets) — cross-check the report id/direction against the
  `lsusb -v` / `usbhid-dump` HID report descriptor (the descriptor is the
  authoritative source for whether a separate analog report id exists).
- Use the OpenRazer `razer.lua` Wireshark dissector to decode while capturing
  (referenced from the RE wiki; dissector file not independently fetched here).

### Definitive confirmation step for the read path (do this first, it's free)
Dump the device's **HID report descriptor** with the physical device attached:
`lsusb -v -d 1532:0244` and/or `usbhid-dump`. This is the authoritative way to
answer "is there a separate report id exposing analog/pressure independent of
config?" — it shows every report id, its IN/OUT direction and usages. Based on
the evidence here, expect the analog array to appear only after the driver-mode
switch (i.e. NOT independent of config), but the descriptor settles it
empirically. (Not run on this desk-research pass — no physical device.)

### About the kirill9617 PoC (lead, not a confirmed shortcut)
`kirill9617` *reported* a working analog PoC in the PR #1577 thread
(decoding the `06...` driver-mode report, hardcoded threshold). However, **no
published branch, fork, or repo was located** — their current public GitHub
repos contain no openrazer fork and no Tartarus Pro / analog code
(checked https://github.com/kirill9617?tab=repositories and the repos API). So
the PoC code is not retrievable today; it would have to be requested from the
author, or simply re-derived via the capture plan above. Treat it as
corroborating evidence that the read path is feasible for `1532:0244`, not as a
ready-to-pull shortcut.

---

## Hardware recon (real device, 2026-06-21)

Read-only dump of the live `1532:0244` on this machine (`lsusb -v` +
`usbhid-dump`; no vendor command sent). This is primary-source structural
evidence that updates the open question in *"READING analog values"* above.

### USB topology

3 interfaces, all HID, one interrupt-IN endpoint each:

| Interface | Subclass / Protocol | EP IN size | hidraw use |
|-----------|---------------------|-----------:|------------|
| 0 | Boot / Keyboard | 8 B | boot keyboard |
| 1 | (none) / Keyboard | **24 B** | NKRO + the analog reports below |
| 2 | (none) / Mouse | 8 B | mouse axes **+ the 90-byte vendor control report** |

Our control channel (the 90-byte `razer_report`) is the vendor **FEATURE**
report on **interface 2**: descriptor tail `06 00 FF 09 02 15 00 25 01 75 08
95 5A B1 01` = Usage Page 0xFF00, Report Size 8, **Report Count 0x5A = 90**,
`FEATURE`. Confirms our transport target. No analog INPUT lives on interface 2.

### A separate analog INPUT report IS declared (interface 1)

Interface 1's report descriptor declares six INPUT report IDs. Three of them —
**Report IDs 0x04, 0x05, 0x06** — are byte-granular, full-range reports that do
not look like digital key data:

```
85 04   Report ID 4          (identical blocks for 0x05, 0x06)
09 03   Usage 0x03           (vendor-shaped; NOT a standard GD usage)
15 00   Logical Min 0
26 FF 00 Logical Max 255
35 00   Physical Min 0
46 FF 00 Physical Max 255
75 08   Report Size 8 bits
95 17   Report Count 23
81 00   INPUT (Data, Array, Absolute)
```

Each is **23 data bytes → 24 bytes on the wire** with the Report ID, which
matches interface 1's EP-IN `wMaxPacketSize = 0x18 = 24`. A per-element
**0..255 logical AND physical** range is the analog-pressure signature: a
standard digital keyboard never scales per-key bytes 0..255. With ~21 physical
keys on the Tartarus Pro, a 23-byte report comfortably carries one
pressure/position byte per key plus a couple of header bytes.

The reports sit on the Generic-Desktop page but with **Usage 0x00 / 0x03**,
i.e. non-standard *vendor-shaped* usages — consistent with "Razer analog
channel", not with any semantically meaningful GD axis. Treat the usage as
opaque.

### Declared ≠ emitted — what this does and does not prove

- **Proven:** report IDs 0x04/0x05/0x06 are *declared in the device's current
  (default) mode*, with analog-shaped structure, on interface 1. This is direct
  evidence the prior section lacked ("no evidence of a default-mode separate
  report-ID") — the declaration is now confirmed.
- **NOT proven:** that the device *emits* live pressure on these reports without
  first being put into driver mode. A device can declare a report and leave it
  dormant until a mode switch. The static descriptor cannot distinguish the two.
- **Honest status: "declared in default mode; emission without driver mode
  unconfirmed."** Do not claim analog is passively readable today, and do not
  claim the descriptor confirms the driver-mode requirement — it speaks to
  neither.

### Free confirmation step for the READ path (do this first; needs keypresses)

This is the zero-write experiment the *"Definitive confirmation step"* section
already calls for, now with the exact node to use:

1. Discover the **interface 1** hidraw node the same way we find interface 2:
   match sysfs `HID_ID=0003:00001532:00000244` AND `bInterfaceNumber==01`.
2. Open it and `read()` in **non-blocking + poll** mode (a blocking read with no
   input just hangs/times out and proves nothing).
3. Have the user **physically press/hold keys** during a ~5 s capture window.
4. Interpret asymmetrically:
   - Frames with **Report ID 0x04/0x05/0x06 whose bytes vary with press depth**
     = **conclusive YES**: analog is emitted in default mode, passively
     readable, no vendor write needed. This would be the ideal outcome — analog
     input with zero risky writes.
   - Only **Report ID 0x01** (standard NKRO) seen = **inconclusive, not a NO**:
     consistent with emission being driver-mode-gated. Document the negative;
     **do not** escalate to a mode switch to "make analog appear."

`read()` on a hidraw node transmits nothing to the device, so this stays inside
the read-only safety bound.

### CONFIGURE path (actuation thresholds) — still capture-gated

Setting the actuation/release points is a **write** on the interface-2 control
channel, and is the part we must reverse from a Synapse capture before sending
anything. Best current skeleton (from OpenRazer #2031 / #1577 and the command
grammar in `01`/`02`):

```
razer_report:
  transaction_id  0x1F        (Pro lighting/config tid; UNVERIFIED for analog)
  command_class   0x02        (keyboard/actuation class per #2031)
  command_id      0x12        (set actuation — direction bit clear = SET)
  data_size       ??          (unknown until captured)
  arguments[]     ?? per-key or per-group: actuation point + release point,
                              each plausibly 0..255 mapped to the same scale as
                              the read bytes above; count/ordering UNKNOWN
```

Every `??` is a guess. **Do not send class 0x02 / id 0x12 to the device.** The
byte-exact `data_size`, argument count, per-key vs global granularity, and
whether a driver-mode switch must precede it are exactly what the Synapse USB
capture (plan in *"Capture plan"* above) must resolve. The read-path experiment
is independent and safe; the write path waits on the capture.

### Hard safety line (unchanged)

Never send `set_device_mode` (class 0x00 / id 0x04) — it resets the Pro. Never
send the analog config (0x02/0x12) or any driver-mode toggle until reversed from
a Synapse capture. When in doubt, read only.

---

## Sources (all URLs cited)

- https://www.razer.com/gaming-keypads/razer-tartarus-pro
- https://www.razer.com/technology/razer-analog-optical-switch
- https://www.razer.com/blog/understanding-razer-switches
- https://www.razer.com/blog/the-definitive-advantage-understanding-razer-analog-optical-switch-technology
- https://mysupport.razer.com/app/answers/detail/a_id/3622/~/razer-tartarus-pro-|-rz07-03110-support-&-faqs
- https://github.com/openrazer/openrazer/issues/1039
- https://github.com/openrazer/openrazer/pull/1577
- https://github.com/openrazer/openrazer/pull/1577#issuecomment-991132396
- https://github.com/openrazer/openrazer/issues/2475
- https://github.com/openrazer/openrazer/issues/2031
- https://github.com/openrazer/openrazer/issues/1579
- https://github.com/openrazer/openrazer/pull/1554/files
- https://github.com/openrazer/openrazer/issues/1458
- https://github.com/openrazer/openrazer/wiki/Unknown-commands
- https://github.com/openrazer/openrazer/wiki/Reverse-Engineering-USB-Protocol
- https://github.com/openrazer/openrazer/blob/master/scripts/wireshark/razer.lua
- https://openrazer.github.io/
- https://docs.polychromatic.app/openrazer/
- https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/913
- https://gitlab.com/CalcProgrammer1/OpenRGB/-/issues/2317
- https://github.com/Drayux/Tartarus
- https://github.com/spipm/Razer-USB-tartarus
- https://github.com/mbuesch/razer/blob/master/HACKING.md
- https://wiki.archlinux.org/title/Razer_peripherals
- https://docs.kernel.org/hid/hidraw.html
