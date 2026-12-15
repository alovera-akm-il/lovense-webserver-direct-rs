#!/usr/bin/env python3
"""Print a BLE device's signal strength once a second, per adapter.

Needs bleak. The device must be advertising (on and not connected).
Usage: rssi_monitor.py ADDRESS [--seconds 60] [--adapter hci0 --adapter hci1]
"""
import argparse
import asyncio
import time

from bleak import BleakScanner


async def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("address")
    p.add_argument("--seconds", type=int, default=60)
    p.add_argument("--adapter", action="append")
    args = p.parse_args()
    adapters = args.adapter or ["hci0"]
    address = args.address.upper()

    window = {a: [] for a in adapters}
    total = {a: [] for a in adapters}
    silent = {a: 0 for a in adapters}

    def listener(adapter):
        def on_adv(device, adv):
            if device.address == address:
                window[adapter].append(adv.rssi)
        return on_adv

    scanners = [
        BleakScanner(listener(a), bluez={"adapter": a, "filters": {"DuplicateData": True}})
        for a in adapters
    ]
    for s in scanners:
        await s.start()
    try:
        start = time.monotonic()
        for second in range(1, args.seconds + 1):
            await asyncio.sleep(max(0, start + second - time.monotonic()))
            cells = []
            for a in adapters:
                got, window[a] = window[a], []
                total[a] += got
                if got:
                    avg = round(sum(got) / len(got))
                    cells.append(f"{a} {avg:4d} dBm (min {min(got)}, max {max(got)}, n={len(got)})")
                else:
                    silent[a] += 1
                    cells.append(f"{a}   -- not heard")
            print(f"{second:3d}s  " + "  |  ".join(cells), flush=True)
    finally:
        for s in scanners:
            await s.stop()

    for a in adapters:
        got = total[a]
        if got:
            print(f"{a}: avg {sum(got) / len(got):.0f}, min {min(got)}, max {max(got)}, "
                  f"readings {len(got)}, silent seconds {silent[a]}/{args.seconds}")
        else:
            print(f"{a}: never heard {address}")


asyncio.run(main())
