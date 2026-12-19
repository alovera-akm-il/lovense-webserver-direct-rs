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

## When the Bluetooth link is lost

Tested three times, in December 2026, with the owner watching it. The first test
ran it alternating level 3 (5 s) and level 7 (5 s), and the link was cut from the
computer (the device blocked, then disconnected through BlueZ) 3.5 s into a
level 7 phase. **The owner saw it stop.** Nothing was sent to it after the
link went. The server noticed at once, and still warns that the toy "may still
be running", which was too cautious for this one.

A second test cut the link from the radio side: the computer's Bluetooth
adapter was powered off 3.5 s into a level 7 phase and kept off for 30 s, which
is closer to a real signal drop (nothing is closed cleanly). The server noticed
within a second, and nothing was sent to the machine while the radio was off.
**The owner saw it stop.** With the radio switched back on it reconnected by
itself 8 s later, with nobody touching it, and was idle: the server sends a stop
on every connect and does not restart the pattern that was running. No power
cycle was needed.

The same test was run a third time, and this time a new command (level 3 for
5 s) was sent after it reconnected. Reconnecting took 39 s that time, against
8 s the time before, so the recovery time varies and nothing here promises a
number. The owner saw it stay still from the reconnect until the new command,
then run for about 5 s and stop. So after a drop it takes commands again with
no power cycle and nobody touching it, and it only runs what is sent after
the reconnect.

(Two earlier runs of this test had the adapter powered on again within about
a second by another program on the same computer, so the link came back
after 6 s and the stop the server sent on reconnecting could not be told apart
from the machine stopping by itself. They are not counted here.)

After the first test (closed from the computer's side, with the device then
blocked in BlueZ) it was out of reach for about six minutes. That is probably
BlueZ forgetting the device after the block, not the machine, but it was not
proven.

With the machine set to carry on by itself after a dropped link (see
[Carrying on after a dropped link](API.md#carrying-on-after-a-dropped-link)), the
same radio drop was run twice with a steady wave at base level 3: the radio was
off for 8 s, the machine reconnected about 4.5 s after it came back, and its
playlist played again by itself, climbing from nothing to level 3 over about 4 s.
The owner saw it stop when the radio went off and start again afterwards (the
second run; the first was not watched). The server sent the stop first and the
first level followed it by about 0.2 s. It was away for 13 s of the 60 s allowed.

How long it took to stop was bounded by comparing the time the server logged
the link lost with the time the owner's "it stopped" message was sent: 4.6 s in
one run and 1.6 s in the other. So it stops within about 1.6 s of the link
going, at the latest. That bound includes the owner's reaction and typing, so
the true time is shorter; it is not a measured stop time.

Not measured: what it does when it is powered off or goes out of range.

## Not known yet

- Whether the speed keeps rising up to 20, and what the strokes per minute are.
- Whether it always stops when the link is lost (see the section above: it did,
  all three times it was tested). Keep its power switch or plug within reach anyway: it is mains
  powered, a stop command cannot reach it without a link, and one Edge 2 did keep
  vibrating after [losing its link](edge2.md#third-live-run).
- Range. The only readings are the ones above, taken with the machine in one place
  near the built-in Intel AX201 adapter.
