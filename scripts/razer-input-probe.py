#!/usr/bin/env python3
"""Log what each button of a Razer mouse sends, to decide whether it needs a driver.

Listens to every evdev node and every hidraw node of each attached Razer device
except the Tartarus Pro, which the tartarust daemon owns. Nothing is grabbed, so
presses still reach the desktop while this runs. Press one button at a time;
each press prints as its own block, for example:

  event11   KEY_1 down  scan 0x7001e
      The kernel turned the press into a standard input event. A remapper that
      grabs that node and re-emits through uinput (as the tartarust daemon does
      for the Tartarus) can bind it to anything, with no Razer protocol involved.

  hidraw7   01 00 00 1e 00 00 00 00 00 00 00 00 00 00 00 00 00
      The raw HID report behind it. A press that shows only raw lines, or evdev
      events that do not tell it apart from another button, has no usable
      standard event: a driver must read and decode hidraw.

A press that prints nothing is handled inside the firmware. Changing it takes
the vendor protocol: switching the device to driver mode or rewriting its
onboard mapping.

Ctrl+C ends the run and prints every distinct input seen.
Needs python-evdev and read access to /dev/input/event* and /dev/hidraw*.
"""

import os
import selectors
import time
from pathlib import Path

import evdev
from evdev import ecodes

RAZER_VENDOR = 0x1532
TARTARUS_PRO_PRODUCT = 0x0244

# Usage Page (Generic Desktop), Usage (Mouse). The kernel decodes this report in
# full into evdev events, and its raw copy is a stream of motion reports.
MOUSE_DESCRIPTOR_PREFIX = bytes.fromhex("05010902")

# Pointer motion, and the high-resolution copies of the wheel events.
IGNORED_RELATIVE_AXES = {
    ecodes.REL_X,
    ecodes.REL_Y,
    ecodes.REL_WHEEL_HI_RES,
    ecodes.REL_HWHEEL_HI_RES,
}

KEY_AUTOREPEAT = 2
KEY_STATES = {0: "up", 1: "down"}
PRESS_GAP_SECONDS = 0.3


def razer_input_devices():
    devices = []

    for path in evdev.list_devices():
        device = evdev.InputDevice(path)
        if device.info.vendor == RAZER_VENDOR and device.info.product != TARTARUS_PRO_PRODUCT:
            devices.append(device)
        else:
            device.close()

    return sorted(devices, key=lambda device: (len(device.path), device.path))


def razer_hidraw_nodes():
    """Return (device path, evdev nodes the kernel decodes from the same HID device) pairs."""
    nodes = []

    for node in Path("/sys/class/hidraw").iterdir():
        hid_device = (node / "device").resolve()
        _bus, vendor, product = hid_device.name.split(".")[0].split(":")
        if int(vendor, 16) != RAZER_VENDOR or int(product, 16) == TARTARUS_PRO_PRODUCT:
            continue
        if (hid_device / "report_descriptor").read_bytes().startswith(MOUSE_DESCRIPTOR_PREFIX):
            continue

        decoded_into = sorted(event_node.name for event_node in hid_device.glob("input/input*/event*"))
        nodes.append((f"/dev/{node.name}", decoded_into))

    return sorted(nodes, key=lambda entry: (len(entry[0]), entry[0]))


def read_input_events(device):
    """Return (input name, printed line, counts as a press) for each event waiting on a node."""
    inputs = []
    scan_code = None

    for event in device.read():
        if event.type == ecodes.EV_MSC and event.code == ecodes.MSC_SCAN:
            scan_code = event.value
            continue
        if event.type == ecodes.EV_SYN:
            continue
        if event.type == ecodes.EV_REL and event.code in IGNORED_RELATIVE_AXES:
            continue
        if event.type == ecodes.EV_KEY and event.value == KEY_AUTOREPEAT:
            continue

        unnamed = f"{ecodes.EV[event.type]} {event.code:#x}"
        names = ecodes.bytype.get(event.type, {}).get(event.code, unnamed)
        name = names if isinstance(names, str) else "/".join(names)
        if event.type == ecodes.EV_KEY:
            line = f"{name} {KEY_STATES[event.value]}"
            if scan_code is not None:
                line += f"  scan {scan_code:#x}"
                scan_code = None
        else:
            line = f"{name} {event.value}"
        inputs.append((name, line, event.value != 0))

    return inputs


def main():
    input_devices = razer_input_devices()
    hidraw_nodes = razer_hidraw_nodes()
    if not input_devices and not hidraw_nodes:
        raise SystemExit("No Razer device other than the Tartarus Pro is attached.")

    selector = selectors.DefaultSelector()
    print("Listening, without grabbing, to:")
    for device in input_devices:
        node = Path(device.path).name
        selector.register(device.fd, selectors.EVENT_READ, (node, device))
        print(f"  {node:9} {device.name}  ({device.phys})")
    for path, decoded_into in hidraw_nodes:
        node = Path(path).name
        selector.register(os.open(path, os.O_RDONLY), selectors.EVENT_READ, (node, None))
        print(f"  {node:9} raw reports behind {' '.join(decoded_into) or 'no evdev node'}")
    print("Press one button at a time. Ctrl+C prints the summary.")

    press_counts = {}
    last_output_time = 0.0

    try:
        while selector.get_map():
            for ready_node, _events in selector.select():
                node, device = ready_node.data
                try:
                    if device is not None:
                        inputs = read_input_events(device)
                    else:
                        report = os.read(ready_node.fd, 1024).hex(" ")
                        inputs = [(report, report, True)]
                except OSError as error:
                    selector.unregister(ready_node.fd)
                    print(f"{node:9} gone: {error.strerror}")
                    continue
                if not inputs:
                    continue

                current_time = time.monotonic()
                if current_time - last_output_time > PRESS_GAP_SECONDS:
                    print()
                last_output_time = current_time

                for name, line, counts_as_press in inputs:
                    print(f"{node:9} {line}")
                    press_counts[node, name] = press_counts.get((node, name), 0) + counts_as_press
    except KeyboardInterrupt:
        pass

    print("\nDistinct inputs seen, with how often each fired (key releases not counted):")
    for (node, name), count in press_counts.items():
        print(f"  {node:9} {name}  x{count}")


if __name__ == "__main__":
    main()
