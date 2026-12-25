# Tartarus Pro: recordings with firmware v1.02

Recorded on 2026-12-23 with a guided check on the keypad (`1532:0244`), all keys pressed one after
another in both modes. What the driver relies on:

| What | Recorded |
|---|---|
| Grid keys in driver mode | report `06` on interface 1, one byte for each key from 01 to 20, in this order. Only changes are sent |
| Thumb button and thumb pad | always normal keys on interface 0, also in driver mode |
| Diagonals of the thumb pad | none of their own. Both directions arrive, 2 to 32 ms apart when pressed, up to 17 ms when released |
| A switch of the mode, in either direction | releases a grid key that is held. A key that stays down is reported again only when its pressure changes |
| Custom frame | light 1 to 19 are the keys 01 to 19, light 20 is the wheel, light 21 is the key 20 |
| Light with the store `00` (live) | visible at once, colour and brightness |
| Light with the store `01` | the keypad saves it and reports no key for about 40 ms |
| A command and its answer | about 16 ms |

The driver therefore never stores a light in the keypad.
