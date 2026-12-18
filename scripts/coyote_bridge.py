#!/usr/bin/env python3
"""coyote_bridge: when Backoff, Defer or Cooldown is pressed on the Coyote console, press the same on the Lovense toys.

The Coyote console (dg-lab-websocket-rs) has the same three buttons. This watches its live feed, the WebSocket the web
page uses, and when a channel on any box goes into a hold, or into a stronger one, it presses that button on every
connected Lovense toy with `POST /api/v1/holds`. It only ever asks the toys to do less. One way only: pressing a button
on the Lovense side does nothing to the Coyote.

    coyote_bridge.py                       # Coyote console on this computer (port 4000), Lovense server as lovensectl finds it
    coyote_bridge.py --coyote http://192.168.1.133:4000 --url http://localhost:4100 --token SECRET
    coyote_bridge.py --dry-run             # say what it would press, press nothing

Only what happens while it is running counts: a hold that is already on when it connects (or reconnects) is not pressed,
and ending a hold early or letting it run out is not copied (each side keeps its own timer). It needs nothing but Python
3.8 or newer, and lovensectl.py beside it. It runs until stopped and keeps trying if either server goes away.
"""
import argparse
import base64
import hashlib
import os
import json
import socket
import struct
import sys
import time
import urllib.parse

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import lovensectl as L  # noqa: E402

DEFAULT_COYOTE = "http://127.0.0.1:4000"
WS_PATH = "/ui/ws"
WS_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"

# A later one replaces an earlier one (the same order on both sides).
RANK = {"defer": 1, "cooldown": 2, "backoff": 3}
CHANNELS = ("A", "B")

# The console sends something at least every 15 s; this much silence means the connection is dead.
SILENCE_LIMIT = 60.0
RETRY_FIRST, RETRY_MAX = 2.0, 30.0


def log(text):
    print("%s  %s" % (time.strftime("%H:%M:%S"), text), flush=True)


# ---------------------------------------------------------------------------------------------------------------------
# What the feed says
# ---------------------------------------------------------------------------------------------------------------------


def holds_in(msg):
    """{(box, channel): kind or None} for every hold the message tells about; {} if it says nothing about holds.

    A `state` message carries `state.channels.A.hold` (one box) or `state.boxes[i].channels.A.hold` (several); a `tick`
    carries `holds.A` or `boxes[i].holds.A`. A hold is an object with a `kind`, or null."""
    out = {}

    def take(box, channel, hold):
        kind = hold.get("kind") if isinstance(hold, dict) else None
        out[(box, channel)] = kind if kind in RANK else None

    t = msg.get("t")
    if t == "state" and isinstance(msg.get("state"), dict):
        s = msg["state"]
        if s.get("boxes"):
            for b in s["boxes"]:
                for ch in CHANNELS:
                    if ch in (b.get("channels") or {}):
                        take(b.get("key", "box"), ch, b["channels"][ch].get("hold"))
        else:
            for ch in CHANNELS:
                if ch in (s.get("channels") or {}):
                    take("", ch, s["channels"][ch].get("hold"))
    elif t == "tick":
        if msg.get("boxes"):
            for b in msg["boxes"]:
                for ch in CHANNELS:
                    if ch in (b.get("holds") or {}):
                        take(b.get("key", "box"), ch, b["holds"][ch])
        else:
            for ch in CHANNELS:
                if ch in (msg.get("holds") or {}):
                    take("", ch, msg["holds"][ch])
    return out


class Watch:
    """Notices holds being pressed. One per connection: what was already there when it began is only remembered."""

    def __init__(self):
        self.seen = {}
        self.primed = False

    def feed(self, msg):
        """The strongest button newly pressed by this message ("backoff", "cooldown" or "defer"), or None."""
        now = holds_in(msg)
        pressed = None
        for key, kind in now.items():
            before = self.seen.get(key)
            if self.primed and kind and RANK[kind] > RANK.get(before, 0) and (pressed is None or RANK[kind] > RANK[pressed]):
                pressed = kind
            self.seen[key] = kind
        # the first full state is the baseline; ticks before it say too little to compare with
        if msg.get("t") == "state" and now:
            self.primed = True
        return pressed


# ---------------------------------------------------------------------------------------------------------------------
# A small WebSocket client (RFC 6455): handshake, text frames in, ping/pong, close.
# ---------------------------------------------------------------------------------------------------------------------


class WSError(Exception):
    """The WebSocket failed or closed."""


class WebSocket:
    def __init__(self, url, timeout=5.0):
        u = urllib.parse.urlparse(url)
        host = u.hostname
        if not host or u.scheme not in ("ws", "http"):
            raise WSError("cannot use %r: give an http:// or ws:// address" % url)
        port = u.port or 80
        try:
            self.sock = socket.create_connection((host, port), timeout)
        except OSError as e:
            raise WSError("cannot connect to %s:%d (%s)" % (host, port, e)) from e
        self.buf = b""
        key = base64.b64encode(os.urandom(16)).decode()
        path = (u.path if u.path not in ("", "/") else WS_PATH) + ("?" + u.query if u.query else "")
        self.sock.sendall(("GET %s HTTP/1.1\r\nHost: %s:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                           "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\nUser-Agent: coyote_bridge\r\n\r\n"
                           % (path, host, port, key)).encode())
        head = self._read_until(b"\r\n\r\n", timeout).decode("latin-1").split("\r\n")
        if " 101 " not in head[0]:
            raise WSError("the console did not accept the WebSocket: %s" % head[0])
        accept = {k.lower(): v.strip() for k, v in (h.split(":", 1) for h in head[1:] if ":" in h)}.get("sec-websocket-accept")
        if accept != base64.b64encode(hashlib.sha1((key + WS_GUID).encode()).digest()).decode():
            raise WSError("the console's WebSocket handshake answer was wrong")

    def _fill(self, timeout):
        self.sock.settimeout(timeout)
        try:
            chunk = self.sock.recv(65536)
        except socket.timeout:
            raise WSError("nothing heard for %d s" % timeout) from None
        except OSError as e:
            raise WSError(str(e)) from e
        if not chunk:
            raise WSError("the console closed the connection")
        self.buf += chunk

    def _read_until(self, marker, timeout):
        while marker not in self.buf:
            self._fill(timeout)
        i = self.buf.index(marker) + len(marker)
        head, self.buf = self.buf[:i], self.buf[i:]
        return head

    def _need(self, n, timeout):
        while len(self.buf) < n:
            self._fill(timeout)
        out, self.buf = self.buf[:n], self.buf[n:]
        return out

    def _send(self, opcode, payload=b""):
        mask = os.urandom(4)
        n = len(payload)
        head = bytes([0x80 | opcode]) + (bytes([0x80 | n]) if n < 126 else bytes([0x80 | 126]) + struct.pack(">H", n))
        try:
            self.sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(payload)))
        except OSError as e:
            raise WSError(str(e)) from e

    def recv_text(self, timeout=SILENCE_LIMIT):
        """The next text message; answers pings and gives up on a close."""
        message = b""
        while True:
            b0, b1 = self._need(2, timeout)
            opcode, fin, n = b0 & 0x0F, bool(b0 & 0x80), b1 & 0x7F
            if n == 126:
                n = struct.unpack(">H", self._need(2, timeout))[0]
            elif n == 127:
                n = struct.unpack(">Q", self._need(8, timeout))[0]
            mask = self._need(4, timeout) if b1 & 0x80 else None
            data = self._need(n, timeout) if n else b""
            if mask:
                data = bytes(b ^ mask[i % 4] for i, b in enumerate(data))
            if opcode == 0x8:
                raise WSError("the console closed the connection")
            if opcode == 0x9:
                self._send(0xA, data)
            elif opcode in (0x1, 0x0):
                message += data
                if fin:
                    return message.decode("utf-8", "replace")

    def close(self):
        try:
            self.sock.close()
        except OSError:
            pass


# ---------------------------------------------------------------------------------------------------------------------
# The bridge
# ---------------------------------------------------------------------------------------------------------------------

WHAT = {"backoff": "Backoff", "cooldown": "Cooldown", "defer": "Defer"}


def press(client, kind, dry_run):
    """Presses `kind` on every connected toy. Never raises: a toy that cannot be held is not a reason to stop watching."""
    if dry_run:
        log("%s pressed on the Coyote: would press it on the toys (dry run)" % WHAT[kind])
        return
    try:
        r = client.press_hold(kind)
    except L.LovenseError as e:
        log("%s pressed on the Coyote, but the toys were not held: %s" % (WHAT[kind], e))
        return
    held, kept = r.get("held", []), r.get("kept", [])
    log("%s pressed on the Coyote: held %s%s" % (WHAT[kind], ", ".join(held) or "nothing",
                                                 "; left as they were: " + ", ".join("%s (%s)" % (k["toy"], k["kind"]) for k in kept) if kept else ""))


def watch_once(coyote_url, client, dry_run, stop=lambda: False):
    """Watches one connection until it fails. Raises WSError."""
    ws = WebSocket(coyote_url)
    log("watching %s" % coyote_url)
    try:
        watch = Watch()
        while not stop():
            try:
                msg = json.loads(ws.recv_text())
            except ValueError:
                continue
            if isinstance(msg, dict):
                kind = watch.feed(msg)
                if kind:
                    press(client, kind, dry_run)
    finally:
        ws.close()


def run(args):
    client = L.Client(args.url, args.token)
    log("Coyote console %s, Lovense server %s%s" % (args.coyote, client.url, " (dry run)" if args.dry_run else ""))
    wait = RETRY_FIRST
    while True:
        started = time.monotonic()
        try:
            watch_once(args.coyote, client, args.dry_run)
        except WSError as e:
            log("lost the Coyote console: %s" % e)
        wait = RETRY_FIRST if time.monotonic() - started > RETRY_MAX else min(wait * 2, RETRY_MAX)
        log("trying again in %d s" % wait)
        time.sleep(wait)


def main(argv=None):
    p = argparse.ArgumentParser(prog="coyote_bridge.py", description="Press Backoff, Defer or Cooldown on the Lovense toys when it is pressed on the Coyote console.")
    p.add_argument("--coyote", default=os.environ.get("COYOTE_URL") or DEFAULT_COYOTE, help="the Coyote console (default: $COYOTE_URL, else %s)" % DEFAULT_COYOTE)
    p.add_argument("--url", help="the Lovense server (default: $LOVENSE_URL, else the port in preferences.json, else %s)" % L.DEFAULT_URL)
    p.add_argument("--token", help="the Lovense server's bearer token (default: $LOVENSE_TOKEN, else preferences.json)")
    p.add_argument("--dry-run", action="store_true", help="say what would be pressed, and press nothing")
    args = p.parse_args(argv)
    try:
        run(args)
    except KeyboardInterrupt:
        return 0


if __name__ == "__main__":
    sys.exit(main())
