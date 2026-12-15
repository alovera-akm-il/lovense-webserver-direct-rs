# Controlling a Lovense Edge 2 over Bluetooth LE

See also the [protocol research](protocol-research.md).

Notes from testing one Edge 2 (firmware `243`) on Linux with BlueZ and Python
`bleak`, December 2026. Other firmware versions and models may differ.
Addresses are written as `AA:BB:CC:DD:EE:FF`; use your own.

## Finding the toy

- Turn it on and leave the light blinking. It must not be connected to a phone
  or to the Lovense app, or it will not be found.
- It advertises the name **`Edger`**, with no `LVS-` prefix. Public docs say
  Lovense names start with `LVS-`, so do not rely on that filter.
- It advertises the service `50300001-0023-4bd4-bbd5-a6920e4c5653`. This fits
  the third-generation Lovense pattern `XY300001-002Z-4bd4-bbd5-a6920e4c5653`.
- Match on the service UUID or the address, then confirm with `DeviceType;`.

## GATT layout

| Service | Characteristic | Properties | Use |
|---|---|---|---|
| `50300001-0023-4bd4-bbd5-a6920e4c5653` | `50300002-0023-4bd4-bbd5-a6920e4c5653` | write, write-without-response | TX: commands |
| | `50300003-0023-4bd4-bbd5-a6920e4c5653` | notify | RX: replies |
| `1d14d6ee-fd63-4fa1-bfa4-8f47b42119f0` | `f7bf3564-fb6d-4e53-88a4-5e37e0326063` | write | **Do not write** |
| | `984227f3-34fc-4045-a5d0-2c581f81a153` | write, write-without-response | **Do not write** |
| Device Information `180a` | `2a29`, `2a23` | read | Manufacturer (`Silicon Labs`), System ID |
| Generic Access `1800` | `2a00`, `2a01` | read (`2a00` also write) | Name (`Edger`, zero-padded), appearance |
| Generic Attribute `1801` | `2a05`, `2b29`, `2b2a` | indicate, read/write, read | Standard housekeeping |

The `1d14d6ee…` service matches the Silicon Labs over-the-air firmware update
service (identified from the UUID, not tested). A stray write could put the toy
into update mode or break it. Only ever write to the TX characteristic.

## Commands

ASCII text ending in `;`, written to TX. Replies arrive as notifications on RX,
so subscribe before writing.

### Tested on this toy

| Command | Effect | Reply |
|---|---|---|
| `DeviceType;` | Model (`P` = Edge), firmware, address | `P:243:AABBCCDDEEFF;` |
| `Battery;` | Battery percentage | `79;` |
| `Vibrate1:n;` | Top motor | echo: `Vibrate1:n;;` |
| `Vibrate2:n;` | The other motor | echo: `Vibrate2:n;;` |
| `Vibrate:0;` | Used as the final stop | `OK;` |

- `n` ranges from 0 (stop) to 20. Levels 3, 8 and 20 were tested on each motor.
- `Vibrate1` and `Vibrate2` do **not** reply `OK;`. They send the command back
  with an extra `;`. The motors run anyway.

### Listed in public docs, not tested here

`PowerOff;`, `Vibrate:n;` with a level above 0, `Mply:…;`, `Preset:n;`,
`GetPatten;`, `Status:1;`, light and auto-switch settings. See
[buttplug.io: Lovense](https://buttplug.io/stpihkal/protocols/lovense/).

## Minimal example

```python
import asyncio
from bleak import BleakClient, BleakScanner

ADDRESS = "AA:BB:CC:DD:EE:FF"
TX = "50300002-0023-4bd4-bbd5-a6920e4c5653"
RX = "50300003-0023-4bd4-bbd5-a6920e4c5653"
BLUEZ = {"adapter": "hci0"}


async def main():
    device = await BleakScanner.find_device_by_address(ADDRESS, timeout=30, bluez=BLUEZ)
    if not device:
        raise SystemExit("toy not found")
    async with BleakClient(device, bluez=BLUEZ) as client:
        await client.start_notify(RX, lambda _, data: print(data))

        async def send(command, wait=1.0):
            await client.write_gatt_char(TX, command.encode(), response=True)
            await asyncio.sleep(wait)

        try:
            await send("Vibrate1:3;", 2)
            await send("Vibrate1:0;")
            await send("Vibrate2:3;", 2)
            await send("Vibrate2:0;")
        finally:
            await send("Vibrate:0;")  # always stop before disconnecting


asyncio.run(main())
```

## Bluetooth adapters on the test machine

| Interface | Hardware | Result |
|---|---|---|
| `hci0` | Built-in Intel AX201 | Finds and controls the toy. Use this one. |
| `hci1` | TP-Link UB500 (USB, behind a hub or dock) | Never heard the toy. Cause unknown. |

- `hci0` was soft-blocked. `rfkill list` shows the state and the rfkill index;
  `rfkill unblock <index>` enables it. It takes a few seconds to power on.
- `hci0`/`hci1` numbers can change between reboots. Pick the adapter by its
  address (`bluetoothctl list`) where possible.
- `hci0` is also the system default, so new pairings tend to use it. To pair on
  the other adapter, run `bluetoothctl`, `select <its address>`, then pair.

## Signal strength

Measured while the toy was advertising (blinking, not connected), so this is not
the signal of a live connection.

60 seconds on both adapters, one line per second:

- `hci0`: average **-74 dBm**, range -89 to -57, 695 readings, heard in every second.
- `hci1`: nothing.

| Seconds | `hci0`, approximate average (dBm) |
|---|---|
| 1–10 | -68 |
| 11–20 | -77 |
| 21–30 | -76 |
| 31–40 | -77 |
| 41–50 | -77 |
| 51–60 | -73 |

An earlier 30-second run averaged -67 dBm. Closer to zero is stronger. Single
readings swing by 10 dB or more, so judge by the average.

### Roaming test

300 seconds on `hci0` while moving the advertising toy between hiding spots:
average **-72 dBm**, range -91 to -56, 3232 readings. The only gap (34 s) was
while the toy was connected, so it never went out of range. `hci1` heard nothing.

Locations were noted afterwards, not matched to timestamps, so treat the ranges
as approximate.

| Situation | Signal (dBm) |
|---|---|
| Same room, various hiding spots (such as behind the couch, about 5 to 8 ft from the adapter) | -68 to -75 |
| Adjacent room | -76 to the -80s |
| Sat on, or hidden behind tables | -80 and weaker |
| In a drawer, shielded by metal | weakest, but still heard |

Sitting on the toy was noted in both the first and third rows, so its effect
probably varies with position.

As a rule of thumb (not tested on this toy): better than -75 is comfortable and
below -80 is marginal. For a live connection, see the next section.

### Live connection test

300 seconds connected on `hci0`, both motors at level 8, one reading per second,
while moving around.

- Signal: average **-73 dBm**, range -81 to -65, 251 readings.
- **One drop**, 58 seconds in, while sitting on a steel chair with the toy
  underneath. It reconnected 47 seconds later, after moving away.
- **The vibration was intermittent while disconnected.** Do not rely on the toy
  stopping by itself when the link is lost. Seen once, so not a general rule.
- There was no warning: the last readings before the drop sat at a steady
  -74 dBm, probably a stale value repeated once data stopped arriving.
- Battery replies went from 78 to 55. Readings taken while the motors run may be
  lower than the true charge.

| Situation | Signal (dBm) |
|---|---|
| Sitting on it on the couch | -75 to -77 |
| Same room, standing far away | -74 to -77 |
| On the way to the next room, one wall in between | -73 to -81 |
| Next room, near the wall, held against the groin | -66 to -75 |
| Sitting on a steel chair with the toy underneath | connection lost |

### Second live run

300 seconds, same setup: average **-78 dBm**, range -88 to -65, 281 readings,
one drop.

| Situation | Signal (dBm) |
|---|---|
| Far side of the next room, on the bed | -65 to -74 |
| In an unshielded drawer on the far side | -70 to -78 |
| Same drawer, shielded with metal | -80 to -85 |
| Held between the buttocks near the drawer, upright | -79 to -86 |
| Same place, upside down | -85 to -88, then connection lost |

- The signal faded to -88 dBm before the drop, so this time there was some
  warning. It reconnected 18 seconds later, once taken out.
- About -88 dBm was the edge here. The first run dropped from a reading of -74,
  so a good reading does not guarantee the link will hold.
- Shielding the drawer cost roughly 10 dB.

### Third live run

Stopped early after about 4 minutes. 141 readings while connected: average
**-78 dBm**, range -87 to -67, one drop.

| Situation | Signal (dBm) |
|---|---|
| Lying on the back, toy on the chest | -68 to -71 |
| Lying on one side, toy against the buttock | -72 to -84 |
| Lying on the back, on top of the toy | -84 to -87 |

- Lying on the toy cost about 16 dB compared with having it on the chest.
- The link dropped at 141 seconds and did not come back. **The stop command
  could not be delivered**, and the toy had to be turned off with its button.
  A server cannot promise that a stop will arrive.

To read the signal of a live connection, use `tools/link_rssi.py`
(`link_rssi(address)`), since a connected toy stops advertising.

To measure again (needs `bleak`):

```sh
python3 tools/rssi_monitor.py AA:BB:CC:DD:EE:FF --seconds 60 --adapter hci0 --adapter hci1
```

## Notes for the Rust server

- Select the adapter explicitly; do not take the first one without checking.
- Subscribe to RX before writing, and accept both `OK;` and an echoed command as
  replies. Treat `ERR;` as failure.
- Send a stop on shutdown, on errors and when a web client goes away.
- On reconnect, send `Vibrate:0;` first and do not resume automatically.
- Show a lost connection clearly. The toy's button is then the only sure stop.
- Clamp levels to 0–20.
- Never write outside the TX characteristic.
