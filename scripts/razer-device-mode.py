#!/usr/bin/env python3
"""Read or set the device mode of an attached Razer device other than the Tartarus Pro.

  ./scripts/razer-device-mode.py           print the current mode
  ./scripts/razer-device-mode.py driver    switch to driver mode
  ./scripts/razer-device-mode.py normal    switch back to normal mode

In driver mode a Razer device may stop sending its normal input and send raw
vendor reports instead; the Tartarus Pro sends no keystrokes at all in it. Run
razer-input-probe.py while in driver mode to see what the buttons send, then
switch back. The device stays in driver mode until something switches it back.

Commands go to the hidraw node whose HID descriptor declares Razer's 90-byte
feature report, using the report layout and checksum from tartarust-protocol.
"""

import argparse
import enum
import fcntl
import functools
import operator
import os
from pathlib import Path

RAZER_VENDOR = 0x1532
TARTARUS_PRO_PRODUCT = 0x0244

# Report Count (90) followed by a Feature item: the 90-byte control report.
CONTROL_REPORT_DESCRIPTOR_ITEMS = bytes.fromhex("955ab1")

# hidraw puts the report ID (0 for this report) in front of the 90 report bytes,
# so report byte N sits at buffer index N + 1.
FEATURE_BUFFER_LENGTH = 1 + 90

# _IOC(_IOC_READ | _IOC_WRITE, 'H', number, length) from linux/hidraw.h.
HIDIOCSFEATURE = (3 << 30) | (FEATURE_BUFFER_LENGTH << 16) | (ord("H") << 8) | 0x06
HIDIOCGFEATURE = (3 << 30) | (FEATURE_BUFFER_LENGTH << 16) | (ord("H") << 8) | 0x07

TRANSACTION_ID = 0x1F
DEVICE_COMMAND_CLASS = 0x00
SET_DEVICE_MODE = 0x04
GET_DEVICE_MODE = 0x84
# Both mode commands carry two argument bytes: the mode and 0x00.
MODE_DATA_SIZE = 0x02
GET_ATTEMPTS = 10


class DeviceMode(enum.IntEnum):
    NORMAL = 0x00
    DRIVER = 0x03


class Status(enum.IntEnum):
    NEW_COMMAND = 0x00
    BUSY = 0x01
    SUCCESSFUL = 0x02
    FAILURE = 0x03
    TIMEOUT = 0x04
    NOT_SUPPORTED = 0x05


def razer_control_node():
    nodes = []

    for node in Path("/sys/class/hidraw").iterdir():
        hid_device = (node / "device").resolve()
        _bus, vendor, product = hid_device.name.split(".")[0].split(":")
        if int(vendor, 16) != RAZER_VENDOR or int(product, 16) == TARTARUS_PRO_PRODUCT:
            continue
        if CONTROL_REPORT_DESCRIPTOR_ITEMS in (hid_device / "report_descriptor").read_bytes():
            nodes.append(f"/dev/{node.name}")

    if len(nodes) != 1:
        raise SystemExit(f"Expected one Razer control node besides the Tartarus Pro's, found: {nodes}")

    return nodes[0]


def exchange(control, command_id, arguments):
    """Send one device-class command and return the argument bytes of the answer."""
    request = bytearray(FEATURE_BUFFER_LENGTH)
    request[2] = TRANSACTION_ID
    request[6] = MODE_DATA_SIZE
    request[7] = DEVICE_COMMAND_CLASS
    request[8] = command_id
    request[9 : 9 + len(arguments)] = arguments
    request[89] = functools.reduce(operator.xor, request[3:89])
    fcntl.ioctl(control, HIDIOCSFEATURE, request)

    # Re-read while the device is busy, or still holds the answer to an earlier command.
    status = None
    for _attempt in range(GET_ATTEMPTS):
        response = bytearray(FEATURE_BUFFER_LENGTH)
        fcntl.ioctl(control, HIDIOCGFEATURE, response)
        if response[7:9] == request[7:9]:
            status = Status(response[1])
            if status != Status.BUSY:
                break

    # OpenRazer and tartarust-hid count a BUSY answer as success.
    if status not in (Status.SUCCESSFUL, Status.BUSY):
        raise SystemExit(f"Command {command_id:#04x} failed: {status.name if status else 'no answer'}")

    return response[9:89]


def main():
    parser = argparse.ArgumentParser(description="Read or set a Razer device's mode.")
    parser.add_argument(
        "mode",
        nargs="?",
        choices=[mode.name.lower() for mode in DeviceMode],
        help="mode to switch to; omit to print the current mode",
    )
    requested_mode = parser.parse_args().mode

    control_path = razer_control_node()
    control = os.open(control_path, os.O_RDWR)
    if requested_mode is not None:
        exchange(control, SET_DEVICE_MODE, bytes([DeviceMode[requested_mode.upper()], 0x00]))

    try:
        mode = exchange(control, GET_DEVICE_MODE, b"")[0]
    except OSError as error:
        raise SystemExit(
            f"Could not read the mode back ({error.strerror}). The device may have"
            " re-enumerated; run this again without arguments to check."
        )

    mode_name = DeviceMode(mode).name.lower() if mode in DeviceMode else f"unknown ({mode:#04x})"
    print(f"{control_path}: {mode_name} mode")


if __name__ == "__main__":
    main()
