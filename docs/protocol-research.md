# Lovense Bluetooth LE protocol: research

A summary of public, community reverse-engineered documentation, gathered in
December 2026. It is not official Lovense documentation.

**Most of this is untested.** For what was confirmed on a real Edge 2, see
[edge2.md](edge2.md).

## Sources

| Source | How it was used |
|---|---|
| [buttplug.io: Lovense protocol](https://buttplug.io/stpihkal/protocols/lovense/) | Read in full. Source of everything below unless noted. |
| [STPIHKAL: Lovense hardware](https://metafetish.gitbooks.io/stpihkal/hardware/lovense.html) | Search excerpt only |
| [lovesense-py: protocol explanation](https://lovesense-py.readthedocs.io/en/latest/protocol.html) | Search excerpt only |
| [TIKAL library](https://tikal-library.readthedocs.io/en/latest/) | Search excerpt only |

Other implementations named by these sources, not examined: buttplug (C#, JS),
`lovesense-rs`, `lovesense-py`, `lovesense-js`.

## Transport

- The first toys used both Bluetooth 2.0 serial (SPP) and BLE.
- Every toy from the Lush onward uses only BLE, with a pair of GATT
  characteristics that mimic a serial port: TX to write, RX to get notifications.
- Advertised names are listed as `LVS-*` (and `LOVE-*` for Bluetooth 2.0
  devices). Early toys use a short ID (`LVS-A011`), newer ones the product name
  (`LVS-Edge36`), with the last two digits giving the firmware version.
  **Our Edge 2 advertises `Edger`, which does not fit this.**
- UUIDs and names can change with firmware updates.

## GATT UUIDs by generation

| Generation | Service | TX (write) | RX (notify) |
|---|---|---|---|
| 1 | `0000fff0-0000-1000-8000-00805f9b34fb` | `0000fff2-0000-1000-8000-00805f9b34fb` | `0000fff1-0000-1000-8000-00805f9b34fb` |
| 2 | `6e400001-b5a3-f393-e0a9-e50e24dcca9e` | `6e400002-b5a3-f393-e0a9-e50e24dcca9e` | `6e400003-b5a3-f393-e0a9-e50e24dcca9e` |
| 3 | `XY300001-002Z-4bd4-bbd5-a6920e4c5653` | `XY300002-002Z-4bd4-bbd5-a6920e4c5653` | `XY300003-002Z-4bd4-bbd5-a6920e4c5653` |

- In generation 3, X is usually 4 or 5, Y is 0 to F and Z is usually 3 or 4. The
  source does not say which values belong to which model. Our Edge 2 is X=5,
  Y=0, Z=3.
- Web Bluetooth needs exact UUIDs, so the source suggests listing all 32
  generation 3 variants.

## Current buttplug device list

Checked December 2026, from
[`lovense.yml`](https://raw.githubusercontent.com/buttplugio/buttplug/master/crates/buttplug_server_device_config/device-config/protocols/lovense.yml)
(device config version 5.57), read through an automated page summary. It lists
**41 service UUIDs**, more than the three generations above.

| Group | Count | TX / RX |
|---|---|---|
| `0000fff0-0000-1000-8000-00805f9b34fb` | 1 | `0000fff2…` / `0000fff1…` |
| `6e400001-b5a3-f393-e0a9-e50e24dcca9e` | 1 | `6e400002…` / `6e400003…` |
| `XY300001-002Z-4bd4-bbd5-a6920e4c5653` (Z = 3 or 4) | 20 | `XY300002…` / `XY300003…` |
| `50300011-0023-4bd4-bbd5-a6920e4c5653` | 1 | `50300012…` / `50300013…` |
| `XY0001…-0023-4bd4-bbd5-a6920e4c5653`, such as `45440001` or `455a0001` | 18 | `XY0002…` / `XY0003…` |

**Matching rule:** 39 of the 41 end in `-4bd4-bbd5-a6920e4c5653`, so match that
ending plus the two older UUIDs. Then pick TX and RX by their properties (write
and notify), and confirm with `DeviceType;`.

Both UUIDs seen on our toys are listed. The list has one Hush entry (`Z`), with
no Hush 2 or size variants. Edge (`P`) has two vibration features; Hush appears
to use the default of one.

## Message format

`Command:argument:argument;` in ASCII. Commands with nothing to return reply
`OK;`, and failures reply `ERR;`. **Our Edge 2 echoes `Vibrate1` and `Vibrate2`
instead of replying `OK;`.**

## Identifying a toy

`DeviceType;` returns `<model>:<firmware>:<MAC address>;`. For example,
`C:11:0082059AD3BD;` is a Nora on firmware 1.1.

| Letter | Model |
|---|---|
| A, C | Nora |
| B | Max |
| H | Solace |
| L | Ambi |
| O | Osci |
| P | Edge |
| S | Lush |
| W | Domi |
| Z | Hush |

The list is probably missing newer models.

## Commands

### General

| Command | Effect | Reply | Listed for |
|---|---|---|---|
| `DeviceType;` | Identify | see above | all |
| `Battery;` | Battery percentage, 0–100 | `85;` | all |
| `PowerOff;` | Turn off | `OK;` | all |
| `Status:1;` | Status; 2 means normal | `2;` | not stated |
| `GetBatch;` | Looks like a production date, `YYMMDD` | `190124;` | Lush 2, Hush, Domi confirmed |

### Motors and air

| Command | Effect | Listed for |
|---|---|---|
| `Vibrate:n;` | Vibration, 0–20 | all |
| `Vibrate2:n;` | Second motor | not stated |
| `Mply:a:b:c;` | Several features at once, -1 to 20; -1 means no change | Flexer, Lapis, Solace; default for toys with more than two features |
| `Rotate:n;` | Rotation speed, 0–20 | Nora |
| `RotateChange;` | Reverse rotation | Nora |
| `Air:Level:n;` | Absolute air level, 0–5 | Max |
| `Air:In:n;`, `Air:Out:n;` | Inflate or deflate by steps | Max |

`Vibrate1:n;` is not on the page we read, but it drives the top motor of our
Edge 2.

### Stored patterns

| Command | Effect |
|---|---|
| `GetPatten;` | List stored pattern numbers, such as `P:01234;` |
| `GetPatten:n;` | Read pattern `n` as digits 0–9, one per half second, split over several messages |
| `Preset:n;` | Loop pattern `n`; 0 stops. Domi takes 0–10; Lush 2 seems to take 0–4 |

The spelling `Patten` is the protocol's own. No command for uploading a pattern
is documented.

### Settings

| Command | Effect | Listed for |
|---|---|---|
| `GetAS;` / `AutoSwith:On:Off;` | Read or set auto-switch (spelled `AutoSwith`) | Domi, Hush, Lush 2 confirmed |
| `GetLight;` / `Light:on;`, `Light:off;` | Read or set the light | Domi, Hush, Lush 2 confirmed |
| `GetAlight;` / `ALight:On;`, `ALight:Off;` | Read or set the second light; note the differing capitals | Domi |
| `GetLevel;` / `SetLevel:n:v;` | Read or set button levels (1 low, 2 medium, 3 high) | Domi |

### Accelerometer

`StartMove:1;` starts a stream and `StopMove:1;` stops it (Max, Nora). Each
message is `G` followed by three 16-bit little-endian values: `GEF008312ED00;`
is `0x00EF`, `0x1283`, `0x00ED`.

## Not covered by the source

- Scanning, pairing, MTU size and write type.
- Which models use which generation 3 UUIDs.
- Number of motors and range per model.
- Error codes beyond `ERR;`.
- Battery change notifications and firmware updates.

## From memory, not verified

These come from the assistant's background knowledge rather than a source read
for this research.

- Some toys prefix the battery reply with `s` (such as `s85;`) while vibrating.
- The `6e400001…` service is the Nordic UART service.
- The `1d14d6ee…` service on our Edge 2 is the Silicon Labs firmware update
  service. Do not write to it.
- `btleplug` is the usual Rust crate for BLE.
