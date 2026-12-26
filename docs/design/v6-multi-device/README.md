# UI v6: several devices

Approved on 2026-12-22 as the design for the multi-device driver, and built in
`crates/tartarust-ui`. The demo stays as the picture to compare with: open `index.html` in a
browser. It was designed for a 2552×1384 window at 150% UI scale.

Palette, type and keycap style still come from [`../v5-bench-instrument.md`](../v5-bench-instrument.md).
This document covers what is new.

## Files

| File | Contents |
|---|---|
| `devices.js` | The SVG drawings, as functions. All coordinates are in here. |
| `app.js` | Pages, side panels, sample data and interaction |
| `app.css` | Layout and colours. `1rem` is 10 design pixels, so `1rem` equals `theme::scaled(10.)`. |

## Layout

- Top bar: one tab per device, with a connection light and the battery level.
- Second bar: the pages of the open device, then Discard and Save (only with unsaved changes),
  then the profile menu.
- Page: the device drawing on the left, one side panel on the right, always in the same place.
- The ☰ menu holds the UI scale, the version and the daemon restart. The status bar, the page
  descriptions and the USB ids are gone.

| Device | Pages |
|---|---|
| Tartarus Pro | Customize, Lighting, Calibration, Macros, Profiles |
| Naga V3 Pro | Customize, Lighting, Performance, Macros, Profiles |
| Mouse Dock Pro | Lighting, Pairing |

## Decisions

- Every text must earn its place. No help sentences.
- One layer at a time. A Base / Hypershift switch sits at the top left of the drawing, on the
  Tartarus and the Naga. The selected key stays selected when the layer changes, and opening
  another device starts on Base.
- In the Hypershift view, amber is an action set on Hypershift. Dim is a key that falls through
  to its Base action, which matches `Keymap` in the daemon's `key_machine.rs`.
- Tartarus keys show the printed number (01 to 20) and what the key does now, instead of the
  default key name.
- Keys are chosen from the searchable list in the side panel. No on-screen keyboard.
- Calibration uses the side panel instead of the pop-up and Edit Mode. Dragging across keys, or
  Shift-click, selects several.
- Not remappable: left, right and wheel click, the 2-button side plate, and the Tartarus wheel.
- The Performance page shows the Naga from above.

## Drawings

| Function | View | Measured from |
|---|---|---|
| `tartarusTop` | from above | a straight-down product photo |
| `tartarusThumb` | facing the thumb pad, round button and key 20 | angled photos only, so the proportions are estimated |
| `nagaTop` | from above, with any side plate | a straight-down product photo |
| `nagaBottom` | from below | a straight-down photo and Razer's manual |
| `nagaSide` | from the left, for the 12, 6 or 2-button plate | a product photo and Razer's manual |
| `dockTop` | from above | product photos |

The Tartarus is the original Pro (`1532:0244`) with the 8-way pad, not the 2026 "V2 Pro" with a
thumbstick. The small arrows printed on keys 08, 12, 13 and 14 are left out on purpose.

The app has them as files in `crates/tartarust-ui/assets/devices`: an `.svg` for the body and a
`.parts` file with the outline of every control, one per line as name, centre, angle, number
size and path. Change those, not `devices.js`. Numbers, labels, lights, selection and key
pressure are not in the files, because the app draws them.

## Where the app differs

- A device only offers the effects that it knows: no Starlight on the Naga and the dock, and no
  Reactive on the dock.
- The light of the Naga and the dock can be left to what they have stored. Reset does that. A save stores
  the light of the Naga's default profile in the mouse, so there Reset shows the last saved one.
- Unpairing a mouse asks once more, because the dock forgets it at once.
- The drawings have 75 % of the size in the demo. Text in fields and panels has not changed.
- Import and export are only for the Tartarus.
- A colour of your own is typed as a hex code.
- The low battery level of the mouse goes from 5 to 25 %, which is what it accepts. The levels of the
  desktop notification stand below it.
- The Naga's Performance page has a container each for DPI, polling rate, lift-off distance, wheel, sleep
  and low battery. It offers the polling rates that the connection takes: all through the dock, up to 1000 Hz
  through the dongle, none on the cable.
- The DPI stage that the mouse starts with has the word START. Under the pointer, another stage shows
  it, too, and a click moves the start there.
- The lift-off distance is Low, Medium, High or Custom. Custom has a slider for lift-off and one for
  landing, and each moves the other one along, because landing is always below lift-off.
- A special button without a bind on Base is "Off" if Hypershift has one and the driver cannot do what
  the button usually does.
- While the mouse charges on the dock, the Lighting pages of both say so and draw that colour.
- The side panel has a Device category with the scroll mode and the DPI stages of the Naga.
- The Lighting pages play the effect on the drawing while the window is active. Breathing, Spectrum and
  Wave have a speed.
- An import lists the programs that keys of the file start, and needs a second click then.

## Only simulated in the demo

- Profiles, macros and colours are sample data.
- Pairing, import, export and the daemon restart do nothing.
- Key pressure in Calibration comes from the browser's keyboard events.

## Not checked yet

- The Naga settings on the Performance page against a real write to the mouse.
