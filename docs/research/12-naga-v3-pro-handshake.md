# Naga V3 Pro: Synapse handshake over the dongle

Captured 2026-12-22 from Synapse 4.0.86 (guest mode) in a Windows 11 VM, mouse on its
own dongle (`1532:00e8`), 2-slot receiver, nothing paired to the Mouse Dock Pro.

- VM, tools and captures: `~/VMs/razer-capture` (`start.sh`, `vm.py`, `decode.py`).
- `01-dongle-first-contact.pcap`: first contact, including Synapse's module install.
- `02-dongle-buttons.pcap`: clean handshake after a reconnect, then button presses.
- The captures contain the mouse's serial number. Do not publish them as they are.

## Findings

1. The transport is the Tartarus one: 90-byte feature report, same checksum. OpenRazer
   sends it to interface 3 for the dongle (`index = 0x03` in PR #2904).
2. Driver mode is the same command as on the Tartarus: `00/04 [03 00]`. In the first
   capture the mode reads `00 00` before it and `03 00` after it. In the second it was
   already `03 00`, and Synapse did not send it again.
3. A sleeping mouse answers with status 0x04 (timeout). Synapse repeated `00/82` five
   times, about 67 ms apart, until the mouse woke. A driver needs the same retry.
4. Synapse uses incrementing transaction ids. OpenRazer uses 0x1F.
5. OpenRazer testers report that the mouse drops back to normal mode after its idle
   timeout (PR #2904), so driver mode has to be sent again after a wake.

## Commands

"OpenRazer" means the meaning comes from its source. "Inferred" is a guess from the values.

| Command | Value seen | Meaning | Source |
|---|---|---|---|
| `00/82` | | serial | OpenRazer |
| `00/84`, `00/04` | `03 00` | device mode | OpenRazer |
| `00/bf` | `02, 01 00e8, 00 ffff` | receiver slots: count, then available + product ID | OpenRazer PR #2817 (dock) |
| `00/c5` | `01 00e8` | paired mouse | inferred |
| `02/30` | `01 00` | scroll mode: 0 tactile, 1 free spin, 2 precision tactile | OpenRazer PR #2904 |
| `02/16` | `01 00` | scroll acceleration | OpenRazer |
| `02/17` | `01 00` | Smart-Reel | OpenRazer |
| `04/06`, `04/86` | 400, 800, 1600, 3200, 6400 | DPI stages | OpenRazer |
| `04/85` | `0640 0640` | current DPI (1600) | OpenRazer |
| `05/80`, `05/81`, `05/8a` | `01`, `05 01`, `05` | onboard profiles: count, list, maximum | inferred |
| `07/80` | `ff` | battery, 0 to 255 | OpenRazer |
| `07/84` | `00` | charging | OpenRazer |
| `07/83` | `012c` | idle timeout, 300 s | OpenRazer |
| `07/01`, `07/81` | `0d` | low battery threshold | OpenRazer |
| `0f/04`, `0f/84` | `54` | brightness | OpenRazer |
| `0f/02`, `0f/03` | | custom effect, colour frames (4 LEDs worth of data) | OpenRazer |
| `02/8c`, `02/0c` | see below | read, write one button's onboard mapping | inferred |
| `00/b9` | `01` | fitted side plate, see "Side plates" | confirmed by swapping plates |
| `00/8e`, `00/93`, `00/b3`, `00/bb`, `02/22`, `02/23`, `07/13`, `15/xx` | | unknown | |

## Onboard button table (`02/8c`)

Request `[01, button, 00 or 01]`. Answer `[01, button, flag, type, length, data...]`.
Synapse reads each button with the third byte 0 and again with 1. Both answers were
identical here, so what that byte selects is unconfirmed (Hypershift layer is likely).

| Button | Type and data | Reading |
|---|---|---|
| `01` to `05` | `01 01 <n>` | mouse buttons 1 to 5 |
| `09`, `0a` | `01 01 09`, `01 01 0a` | scroll up, down |
| `0b`, `0c` | `06 01 01`, `06 01 02` | DPI stage up, down |
| `0e` | `07 01 04` | cycle profile |
| `34`, `35` | `0e 01 68`, `0e 01 69` + `0014` | repeat scroll left, right |
| `39` | `0c 01 01` | Hypershift |
| `40` to `4b` | `02 01 00 <key>` | 12-button plate: HID keys 1 to 0, -, = |
| `50` to `55` | `02 01 00 <key>` | 6-button plate: HID keys 1 to 6 |
| `6a` | `12 01 01` | cycle scroll mode |
| `80` | empty | probably AI Prompt Master (the only button left over) |

## Unprompted reports (interface 1, endpoint 0x82, report 0x05)

| Report | Reading |
|---|---|
| `05 02 0320 0320` | current DPI (800) |
| `05 09 03 01` | link state |
| `05 0e <plate>` | side plate removed or fitted, see "Side plates" |
| `05 31 ff 00 00 01` | battery? |
| `05 0c 00` | charging? |

## What each button sends in driver mode

From `02-dongle-buttons.pcap`, pressed one at a time in a known order with the 2-button
side plate fitted. Every press was a separate event with its own release.

Interface 0 (endpoint 0x81), 8 bytes: `[buttons, 00, 00, wheel, x (16 bit), y (16 bit)]`.
The x and y positions are read off motion samples, not checked against the descriptor.

| Input | Report |
|---|---|
| Left, right, wheel click | byte 0 = `01`, `02`, `04` |
| Side plate, rear button | byte 0 = `08` |
| Side plate, front button | byte 0 = `10` |
| Wheel tilt left, right | byte 0 = `20`, `40` |
| Scroll up, down | byte 3 = `01`, `ff` |

Interface 1 (endpoint 0x82), 16 bytes: report `04`, then the codes held down. Release is
`04 00...`.

| Button | Code | PR #2904 |
|---|---|---|
| DPI up | `20` | same |
| DPI down | `21` | same |
| Scroll mode | `54` | not listed |
| AI Prompt Master | `d2` | same |
| Hypershift | `59` | same |
| Profile (underneath) | `50` | not listed |

In driver mode the mouse does not act on these buttons itself. Synapse did:

- DPI up or down: `04/06` with the whole stage table and a new active stage in the second
  byte (`04` after DPI up, `03` after DPI down), then `04/86` to read it back.
- Scroll mode: `02/30 [01 01]`. The mouse then reported `05 39 01`, so report `05 39` is
  the new scroll mode.

## Side plates

The mouse sends `05 0e <plate>` on interface 1 the moment a plate comes off or goes on,
without being asked. `00/b9` returns the same value on request, which gives the plate at
startup. Synapse sends `00/b9` after every `05 0e`.

| Value | Plate |
|---|---|
| `00` | none |
| `01` | 2-button |
| `03` | 12-button |
| `04` | 6-button |

Recorded in `02-dongle-buttons.pcap` at 458 s to 469 s: 2-button off (`00`), back on
(`01`), off (`00`), 6-button on (`04`). At 688 s to 700 s: 6-button off (`00`), 12-button on
(`03`).

After a plate goes on, Synapse writes buttons `0b`, `0c`, `6a` and `39` (DPI up, DPI
down, scroll mode, Hypershift) again with `02/0c`, once with third byte 0 and once with 1.
It writes the default actions, so what this achieves is unknown.

Buttons of both plates arrive as standard keyboard reports on interface 2 (endpoint 0x83),
8 bytes, key in byte 2, even in driver mode. Checked against the printed numbers.

| Plate | Printed numbers | Keys |
|---|---|---|
| 6-button | 1 to 6 | `1e` to `23` (HID keys 1 to 6) |
| 12-button | 1 to 12 | `1e` to `27`, `2d`, `2e` (HID keys 1 to 9, 0, -, =) |

The keys overlap, so a driver has to use the plate value to tell button 1 of one plate from
button 1 of the other.

## Next

- Driver mode is not needed, although an OpenRazer tester (PR #2904) found that the Hypershift button
  sends nothing in normal mode: see "Special buttons without driver mode".
- Not recorded yet: the dock, and pairing the mouse to it.
- Synapse left the mouse in driver mode when the dongle was detached. It also stored its own
  settings: DPI stage 3 (1600; the mouse reported 800 at first contact) and brightness `54`.
  A driver has to restore normal mode on exit, as it does for the Tartarus.

## Mouse Dock Pro: first contact, nothing paired

Captured 2026-12-22 in `03-dock-first-contact.pcap`. Firmware 2.01.00.

| Command | Answer | Meaning |
|---|---|---|
| `00/bf` | `02, 00 ffff, 00 ffff` | two pairing slots, both empty |
| `00/87`, `00/93` | `02 01 00 00` | firmware 2.01.00 |
| `00/84`, then `00/04 [03 00]` | `00 00`, then `03 00` | driver mode, as on the mouse |
| `0f/84 [01 0f]` | `ff` | dock light brightness |
| unprompted `05 3c 01` | | arrives with the switch to driver mode, meaning unknown |

- Synapse uses transaction ids `e0` and up for the dock, and `00` to `1e` for the mouse on its
  dongle. Before pairing, only id `ff` got answers from the dock's own commands. This fits
  the top three bits being an address: 7 for the receiver, 0 for the first paired mouse. It
  also explains why OpenRazer uses `ff` for the dock and `1f` for the mouse. Check it after
  pairing.
- Synapse 4 does not offer dock firmware updates. Razer publishes them at
  https://mysupport.razer.com/app/answers/detail/a_id/6387.

## Mouse Dock Pro: firmware update

Updated from 2.01.00 to 2.02.00 on 2026-12-22 with Razer's standalone updater, run in the VM
(`04-dock-firmware-update.pcap`).

- The dock has two firmware parts. `00/93` with size 08 returns both versions
  (`02 02 00 00 02 02 00 00` after the update).
- For the first part the dock restarts as `1532:110e` "RAZER BOOTLOADER". A VM has to be given
  the USB port, not the product ID (`./vm.py attach-port`), and the user needs access to that
  port. OpenRGB's udev rules do not cover `110e`; a temporary rule for port 8-4.3 did.
- The second part is written while the dock keeps its normal ID.
- The handshake with Synapse is the same on 2.02.00, apart from the version.

## Pairing the mouse to the dock

Captured 2026-12-22 in `05-dock-pairing.pcap`, dock firmware 2.02.00. The mouse was awake and
in 2.4 GHz mode, with one of its buttons held down.

| Step | Traffic |
|---|---|
| start scan | `00/46 [01]`, then report `05 37 01` |
| mouse found, about 10 s later | report `05 37 02 01 00e8` |
| pair | `00/41 [01 00e8]`, then reports `05 36 01` and, 0.5 s later, `05 36 02` |
| slot filled | `00/bf` answers `02, 00 00e8, 00 ffff`: slot 1 has the mouse, link not up yet |
| link up | reports `05 09 03 01`, `05 02` (DPI), `05 0e` (side plate) |
| mouse setup | the same sequence as on the dongle, starting with `00/86`, `00/b9`, `00/82` |

- Synapse paired as soon as the scan found the mouse, without asking.
- `05 09 02 01` means link down and `05 09 03 01` link up. The mouse did not answer for about
  a second after pairing (`00/86` was sent four times before the first answer).
- Confirmed: the top three bits of the transaction id are an address. `e0` to `ff` reach the
  dock, `00` to `1f` the mouse in slot 1. Both work on the same control node (interface 0).
- On Linux, `00/04`, `00/84`, `00/b9`, `00/c0`, `02/b0`, `04/85`, `07/80` and `07/84` with id
  `1f` all reached the mouse through the dock.
- Read the mouse's firmware with `00/87` (`01 00 09 00`, 1.00.09). Through the dock, `00/93`
  with id `1f` returns the dock's version instead.
- `00/c0 [01 00]` answers `01 08`: polling rate as a divider of 8000 Hz, so 1000 Hz (OpenRazer).
- As on the dongle, Synapse leaves driver mode on when the dock is detached, on the dock and
  on the mouse. Both need `00/04 [00 00]`, one with id `ff` and one with `1f`.

## Onboard settings, and what Synapse overwrites

Synapse writes its own defaults to the onboard profile as soon as it sees the mouse, without
asking. It replaced the user's single 800 DPI stage with five stages and set brightness from
`00` to `54`. Back up the settings before attaching the mouse to the VM again.

Restored from Linux through the dock, id `1f`, and read back:

| Setting | Command |
|---|---|
| one DPI stage, 800 | `04/06` size 26 `[01 01 01 00 0320 0320 0000]`: profile, active stage (from 1), count, then per stage: index (from 0), x, y, `0000` |
| current DPI, 800 | `04/05` size 07 `[01 0320 0320 0000]` |
| lighting off | `0f/04` size 03 `[01 00 00]`: zone `00` writes all zones, but reads need zone `01`, `04` or `05` |

- Synapse wrote these too, without reading them first, so the earlier values are unknown:
  `02/16`, `02/17`, `02/22`, `02/23`, `02/30`, `07/01`, `07/13`, `15/00`, `15/07`, `15/0b`.
- The button table was read before Synapse wrote to it and already had these values, so no
  button assignment was lost. Reads return the same row for both values of the third byte.
- The driver must not write onboard settings unless the user changes them.

## Live and stored values

Checked on 2026-12-23 through the dock with `~/.cache/tartarust/naga-check.py` (log next to it).
The first argument of a setting is the store: `00` live, `01` stored. Both can be read.

| Setting | Written with store `00` | Stored value |
|---|---|---|
| dock effect `0f/02`, dock brightness `0f/04` (zone `00`) | visible at once | unchanged |
| mouse effect `0f/02`, mouse brightness `0f/04` (zone `00`) | visible at once on wheel and logo | unchanged |
| DPI `04/05` | pointer changes at once | unchanged |
| scroll mode `02/30` | works, report `05 39 <mode>` | **changes with it**, in both directions |

- Scroll mode `02/30`: the mouse answers ok about 25 ms before the new mode can be read (57.631 and 57.656 s, 58.626 and 58.654 s in the log). The daemon therefore reads for up to 300 ms.
- Polling rate `00/40`: live only through the dock. Over the cable the mouse refuses `00/c0`.
- Scroll mode button in normal mode: the mouse itself changes both stores with every press. The driver
  storing it on a press would therefore be nothing new.
- Button table `02/0c`, tilt left (`34`), store `00`: F13 arrived on interface 2 (`68`) in **normal
  mode**, stored value unchanged. DPI up (`0b`) was written with third byte `01`; the answer was ok,
  but nothing changed and the button kept its function. Try third byte `00` before step 12.
- Switching off and on: every live value is gone. Sleep starts after 300 s: driver mode is gone after
  the wake (the light was already lost before, so it was not tested on its own).
- Reports of the dock: `05 09 02 01` when the mouse sleeps, is switched off or gets its cable,
  together with releases of what it held; `05 09 03 01`, `05 02` (DPI) and `05 0e` when it is back.
  Everything live has to be sent again after `05 09 03 01`.
- `05 0c 01` when charging starts, `05 0c 00` when it ends.
- A command to a sleeping mouse gets status `04`.
- Cable (`00e7`): four interfaces, and each answers commands with id `1f`. Interface 3 is the one that
  has nothing else. Dongle (`00e8`): only interface 3 answers. The mouse did not link to it while it
  was paired to the dock.
- Driver mode through the dock: the same codes as in the table for the dongle.
- While the mouse charges on the dock, the live effect of both reads static green. When it was taken
  off (`05 0c 00`), both went back to the stored effect. Live lighting has to be sent again then.
- 600 commands alternating between dock and mouse without a pause: no failure, 16 ms each.
- The live brightness of the mouse read `3f` right after the scroll mode was changed, `ff` before. Why
  is unknown.

## A stored light, and the light after a wake

Seen on 2026-12-26 through the dock.

- `0f/02` size 06 `[01 00 00 00 00 00]` stores the effect Off for all zones. It could be read at once. Whether
  the mouse then stays dark after a sleep was not checked yet, and neither was an effect with a speed.
- After that write, the live effect was Off and the live brightness `00`, the stored one. So a stored light
  also shows at once, and a live one has to be sent again.
- Before it, with spectrum and brightness `00` stored, the mouse lit up after a sleep although the driver had
  sent Off and `ff` right after its first answer. The live values were then spectrum and `3f`. So the mouse
  replaces what it gets that early. When it is ready for a live light was not measured.

## Special buttons without driver mode

Checked on 2026-12-23 through the dock with `~/.cache/tartarust/naga-buttons.py`.

- `02/0c [00, button, layer, 02, 01, 00, <HID key>, 00, 00, 00]` gives a button another key live, in
  normal mode. It works for all eight: `0b`, `0c`, `6a`, `80`, `39`, `0e`, `34`, `35`. The keys arrive on
  interface 2, the one of the side plate, with a press and a release of their own.
- The third byte of write and read is a layer: `00` and `01` are two entries. `00` is the one that the
  press used. The earlier try with DPI up only wrote layer `01`, so nothing changed.
- The stored table (store `01`) did not change. Writing the old entry back restores the function; only
  the third byte of the answer stays `00` instead of `01`.
- So a driver needs no driver mode for this mouse: it takes the keyboard node of interface 2, writes a
  key for every bound button, and leaves the unbound ones to the mouse. After sleep and after a switch
  off the entries are gone and have to be written again.
- Writing a light to one zone (`01`, `04`, `05`) works like writing to all (`00`).
- A real change of a button, the DPI or the polling rate leaves the live light alone.
- A sleeping mouse answers a command only after about 0.5 s, so the driver usually sees no answer at all.

## What the code of Synapse says

Read on 2026-12-25 from the pages of Synapse 4 for the mouse and the dock, as the VM had them in its cache.
No device was attached. Together with the captures from above:

- A stage is picked with `04/06` and store `01`, so Synapse changes the stored start stage with every pick.
  No capture has a `04/06` with store `00`.
- For a DPI that is only live it sends `04/05` with store `00` and reads that back, as this driver does.
- Polling rates: 125, 500 and 1000 Hz for the mouse alone, and also 2000, 4000 and 8000 Hz through the dock.
  It never offers 250 Hz. With a second device paired to the dock it limits the mouse to 1000 or 2000 Hz,
  which depends on the firmware.
- While it runs, it draws every effect itself, frame by frame (`0f/02` with effect `08`, then `0f/03`). It has
  no call that sends Breathing with a speed to these two devices, so it cannot tell whether they follow one.
- Its library has a setting for the light during a charge: `03/90` reads it, `03/10` writes one byte. The pages
  of the mouse and the dock do not use it. The dock passes the question on to the mouse, which was asleep.
- It keeps the mouse in driver mode, so what the buttons do by themselves cannot be seen there.

## Lift-off distance ("Smart Tracking")

Recorded on 2026-12-25 through the dock in `06-dock-lift-off.pcap`, with one change at a time on the
Calibration page of Synapse. The first argument is the store, the second the sensor, which is always `04`.

| Change in Synapse | Commands |
|---|---|
| distance low, medium, high | `0b/03 [00 04 01]`, then `0b/0b [00 04 01 <00, 01, 02>]` |
| Asymmetric Cut-off on, or one of its distances | `0b/03 [00 04 01]`, `0b/0b [00 04 04 00]`, then `0b/05 [00 04 <lift-off> <landing> 00 00 00 00 00 00]` |
| Asymmetric Cut-off off | `0b/03 [00 04 01]`, `0b/0b [00 04 01 01]` |

- `0b/03` opens the setting, `0b/0b` sets mode and height, `0b/05` the two distances. Each distance is the
  number on the page less one: 13 and 12 are sent as `0c 0b`. The highest lift-off is 26, the lowest 2.
- They are read with `0b/83`, `0b/8b` and `0b/85` and the arguments `[<store> 04]`.
- Synapse only writes the store `00`, but the store `01` reads the same afterwards. So there seems to be a
  single value, as for the scroll mode. The mouse also takes the store `01`.
- `0b/03` is only the key to it. After a restart of the mouse `0b/83` reads `00`, but mode and distances are still
  there and count. Without it, `0b/05` fails. `0b/03 [00 04 00]` also sets mode `01` with height `02`, so there is
  no reason to send it.
- Before the test, the mouse had `0b/83` = `00`, mode `01` with height `01`, and the distances `0c 0b`. That is medium.
- Measured with a bank card under each side of the mouse: lift-off 26 and landing 25 gave 988 reports a second, 2
  and 1 gave none, also after the mouse was switched off and on. A normal sleep was not tried.
- The mouse sends no report of its own about it. Opening the page sends nothing either.
- Synapse sent no sensor command when it connected.

Also seen: the switch from driver mode to normal mode sets the live brightness to the stored one.

## Polling rate, measured

Measured on 2026-12-25 through the dock at 6400 DPI, while the mouse was moved in quick circles for 12 to 18
seconds. Synapse set the rate with `00/40 [01 08]` and `00/40 [01 01]`, and the store `00` read the same.

| Rate | Read by | Reports per second | Time between two reports |
|---|---|---|---|
| 1000 Hz | the VM | 999 | 1000 µs for 99.9 % |
| 8000 Hz | the VM | 5798 | 125 µs for 62 %, 250 µs for 37 % |
| 8000 Hz | Linux, from hidraw | 7433 | 125 µs for 92 %, 250 µs for 8 % |

- USB passthrough cannot keep up with 8000 Hz. Measure that on the host.
- The dock runs at 480 Mbit/s and may be asked every 125 µs. Whether the last 8 % are lost on the radio or on
  the way to the computer is not known.
- The higher rate is real. At most 0.05 % of the reports had no movement. If the mouse measured once per
  millisecond and split that, the eight reports of a block would follow from their total. 1.0 counts per report
  are left over, against 0.43 for a simulated mouse that does so, and 0.45 and 0.52 for one that measures 2000
  or 4000 times a second.

## Not known yet

The driver assumes what stands in the second column.

| Question | Assumed |
|---|---|
| Does `04/06` with store `00` change the stored stages, as `02/30` changes the stored scroll mode? | Yes, so a pick of a stage only writes `04/05` |
| From which stage do the mouse's own DPI buttons count after a `04/05`? | Nothing. The driver follows the DPI that the mouse tells |
| Does a press of them change the stored start stage? | Nothing. The driver reads the table again |
| Does the DPI report of a wake always come before the driver has asked everything? | Yes. A later one counts as a press |
| Does the mouse show a colour while it charges on its cable with a battery that is not full? | No |
| Does the mouse know `03/90`, and what is it set to? | Nothing. The driver does not ask |
| Does the scroll mode button always go up and back down? | Yes, from four presses |

## Speed of the effects

- Argument 4 of `0f/02` is the speed of the wave: `28` is normal, lower is faster (OpenRazer).
- The dock had `[.. 03 01 28 01 ..]` stored for its spectrum, so it keeps a `28` at the same place there. OpenRazer
  sends 0 for spectrum and breathing. Whether they follow this byte has to be seen on the devices.
- Polling rate: 1000 Hz on the cable and the mouse's own dongle, up to 8000 Hz through the Mouse Dock Pro or the
  HyperPolling dongle (Razer, Tom's Hardware review of the Naga V3 Pro).
