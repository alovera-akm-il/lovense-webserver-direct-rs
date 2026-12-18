# Controlling a Lovense Mini Sex Machine over Bluetooth LE

See also the [protocol research](protocol-research.md) and the
[Edge 2 test notes](edge2.md).

Notes from one Mini Sex Machine (model code `FS`, firmware `04`) on Linux with
BlueZ, driven by this server, December 2026. Other firmware versions may differ.
Addresses are written as `AA:BB:CC:DD:EE:FF`; use your own.

**The replies show that commands were accepted. Its owner reports that it already
moves at level 1. Its speed at each level was not measured.**

## At a glance

| | |
|---|---|
| Model code (`DeviceType;`) | `FS` |
| Firmware tested | `04` |
| Advertised service | `46530001-0023-4bd4-bbd5-a6920e4c5653` |
| Outputs | One: thrust speed, levels 0–20 |
| Lowest level that moves it | 1 (reported by the owner) |
| Power | Mains, so the battery always reads 100 |
| Pairing | Not needed |

## Finding it

- It advertises a name of its own, with no `LVS-` prefix, so do not filter on the
  name. Match the service UUID, then confirm with `DeviceType;`.
- A connected toy stops advertising, so disconnect it from a phone or the Lovense
  app first.

## GATT layout

| Service | Characteristic | Properties | Use |
|---|---|---|---|
| `46530001-0023-4bd4-bbd5-a6920e4c5653` | `46530002-0023-4bd4-bbd5-a6920e4c5653` | write, write-without-response | TX: commands |
| | `46530003-0023-4bd4-bbd5-a6920e4c5653` | notify | RX: replies |
| `1d14d6ee-fd63-4fa1-bfa4-8f47b42119f0` | `f7bf3564-fb6d-4e53-88a4-5e37e0326063` | write | **Do not write** |
| | `984227f3-34fc-4045-a5d0-2c581f81a153` | write, write-without-response | **Do not write** |
| Device Information `180a` | `2a29`, `2a23` | read | Manufacturer name, System ID |
| Generic Access `1800` | `2a00`, `2a01` | read (`2a00` also write) | Name, appearance |
| Generic Attribute `1801` | `2a05`, `2b29`, `2b2a` | indicate, read/write, read | Standard housekeeping |

The `1d14d6ee…` service matches the Silicon Labs over-the-air firmware update
service, as on the Edge 2. A stray write could put the machine into update mode or
break it. Only ever write to the TX characteristic. The negotiated MTU was 247.

## Commands

ASCII text ending in `;`, written to TX. Replies arrive as notifications on RX,
so subscribe before writing.

| Command | Effect | Reply |
|---|---|---|
| `DeviceType;` | Model, firmware, address | `FS:04:…;` |
| `Battery;` | Battery percentage | `100;` when still, `s100;` while the motor runs |
| `Vibrate:n;` | Thrust speed `n`, 0–20 | `OK;` |
| `Vibrate:0;` | Stop | `OK;` |

- The command is called `Vibrate` although it sets the thrust speed.
- The leading `s` in the battery reply means the number cannot be parsed as it
  stands. Strip it first.
- No other command was tried. In particular, nothing that reverses, sets the
  stroke length or sets a position is known.

## Level test

One run, going up from 4 to 20. The level climbed 2 a second to the target, held,
then stopped. Each level was accepted and the link stayed up throughout.

| Target level | Run time, with the climb (s) | Signal (dBm) |
|---|---|---|
| 4 | 10 | -77 to -74 |
| 8 | 12 | -76 to -74 |
| 12 | 14 | -76 to -72 |
| 16 | 16 | -75 to -73 |
| 20 | 18 | -77 to -72 |

## How this server treats it

- Type `machine`, recognised from the advertised service or the `FS` model code.
- A new machine is **limited to level 8**. To allow more:
  `python3 scripts/lovensectl.py max <toy> 20`, or edit the toy on the web page.
- While playing, its output changes by **at most 2 levels a second**, so going
  from 0 to 20 takes 10 seconds. A stop is immediate. The machine itself was not
  tested without this limit.
- A stop is sent first on every connection, and nothing starts by itself.
- A pattern runs on it only if the pattern lists `machine`. Uploaded and new
  patterns do not list it until someone ticks it.

## Not known yet

- Whether the speed keeps rising up to 20, and what the strokes per minute are.
- **What it does when the Bluetooth link is lost.** Assume it keeps running: it is
  mains powered, so it will not run flat, and a stop command cannot reach it.
  Keep its power switch or plug within reach. (One Edge 2 did keep vibrating
  after [losing its link](edge2.md#third-live-run).)
- Range. The only readings are the ones above, taken with the machine in one place
  near the built-in Intel AX201 adapter.
