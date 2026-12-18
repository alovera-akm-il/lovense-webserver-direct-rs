#!/usr/bin/env python3
"""Tests for coyote_bridge.py.

The first group needs nothing. The second runs the bridge against a stand-in for the Coyote console's live feed and the
real Lovense server with simulated toys (`--sim`, see test_lovensectl.py), so no toy or file of yours is touched.

    python3 scripts/test_coyote_bridge.py
"""
import base64
import hashlib
import json
import os
import queue
import socket
import struct
import subprocess
import sys
import threading
import time
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import coyote_bridge as B  # noqa: E402
import lovensectl as L  # noqa: E402
from test_lovensectl import Server, find_binary  # noqa: E402


def state(a=None, b=None):
    return {"t": "state", "state": {"channels": {"A": {"hold": a and {"kind": a, "phase": "hold"}}, "B": {"hold": b and {"kind": b, "phase": "hold"}}}}}


def tick(a=None, b=None):
    return {"t": "tick", "holds": {"A": a and {"kind": a}, "B": b and {"kind": b}}}


class Watching(unittest.TestCase):
    def test_a_hold_that_starts_is_pressed_once(self):
        w = B.Watch()
        self.assertIsNone(w.feed(state()))
        self.assertIsNone(w.feed(tick()))
        self.assertEqual(w.feed(tick(a="defer")), "defer")
        self.assertIsNone(w.feed(tick(a="defer")), "the same hold, still there")
        self.assertIsNone(w.feed(tick()), "it ended: nothing to copy")
        self.assertEqual(w.feed(tick(b="cooldown")), "cooldown")

    def test_a_stronger_one_is_pressed_and_a_weaker_one_is_not(self):
        w = B.Watch()
        w.feed(state())
        self.assertEqual(w.feed(tick(a="defer")), "defer")
        self.assertEqual(w.feed(tick(a="backoff")), "backoff")
        self.assertIsNone(w.feed(tick(a="defer")), "weaker than what was there")

    def test_the_strongest_of_several_channels_is_the_one_pressed(self):
        w = B.Watch()
        w.feed(state())
        self.assertEqual(w.feed(tick(a="defer", b="backoff")), "backoff")

    def test_what_was_already_there_when_it_began_is_not_pressed(self):
        w = B.Watch()
        self.assertIsNone(w.feed(tick(a="backoff")), "before the first state there is nothing to compare with")
        self.assertIsNone(w.feed(state(a="backoff")))
        self.assertIsNone(w.feed(tick(a="backoff")))
        self.assertEqual(B.Watch().feed(state(a="cooldown")), None)

    def test_several_boxes_are_told_apart(self):
        w = B.Watch()
        w.feed({"t": "state", "state": {"boxes": [{"key": "box-1", "channels": {"A": {"hold": None}, "B": {"hold": None}}},
                                                  {"key": "box-2", "channels": {"A": {"hold": None}, "B": {"hold": None}}}]}})
        self.assertEqual(w.feed({"t": "tick", "boxes": [{"key": "box-1", "holds": {"A": None, "B": None}}, {"key": "box-2", "holds": {"A": {"kind": "defer"}, "B": None}}]}), "defer")
        self.assertEqual(w.feed({"t": "tick", "boxes": [{"key": "box-1", "holds": {"A": {"kind": "defer"}, "B": None}}, {"key": "box-2", "holds": {"A": {"kind": "defer"}, "B": None}}]}), "defer",
                         "a new hold on box 1 counts, though box 2 already has the same")
        self.assertIsNone(w.feed({"t": "tick", "boxes": [{"key": "box-1", "holds": {"A": {"kind": "defer"}, "B": None}}, {"key": "box-2", "holds": {"A": {"kind": "defer"}, "B": None}}]}))

    def test_other_messages_are_ignored(self):
        w = B.Watch()
        w.feed(state())
        for m in ({"t": "paw", "id": "x"}, {"t": "pawprints"}, {"t": "tick"}, {"t": "state"}, {}, {"t": "tick", "holds": {"A": {"kind": "bogus"}}}):
            self.assertIsNone(w.feed(m), m)


class FakeConsole:
    """Stands in for the Coyote console's /ui/ws: accepts connections and sends what the test queues."""

    def __init__(self):
        self.srv = socket.socket()
        self.srv.bind(("127.0.0.1", 0))
        self.srv.listen(5)
        self.port = self.srv.getsockname()[1]
        self.out = queue.Queue()
        self.connections = 0
        self.alive = True
        threading.Thread(target=self._accept, daemon=True).start()

    @property
    def url(self):
        return "http://127.0.0.1:%d" % self.port

    def _accept(self):
        while self.alive:
            try:
                c, _ = self.srv.accept()
            except OSError:
                return
            self.connections += 1
            threading.Thread(target=self._serve, args=(c,), daemon=True).start()

    def _serve(self, c):
        data = b""
        while b"\r\n\r\n" not in data:
            chunk = c.recv(4096)
            if not chunk:
                return
            data += chunk
        key = [l.split(":", 1)[1].strip() for l in data.decode().split("\r\n") if l.lower().startswith("sec-websocket-key")][0]
        accept = base64.b64encode(hashlib.sha1((key + B.WS_GUID).encode()).digest()).decode()
        c.sendall(("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: %s\r\n\r\n" % accept).encode())
        mine = queue.Queue()
        self.out, old = mine, self.out  # the newest connection gets what is sent from now on
        while self.alive:
            try:
                item = mine.get(timeout=0.2)
            except queue.Empty:
                continue
            if item is None:
                c.close()
                return
            payload = json.dumps(item).encode()
            head = bytes([0x81]) + (bytes([len(payload)]) if len(payload) < 126 else bytes([126]) + struct.pack(">H", len(payload)))
            try:
                c.sendall(head + payload)
            except OSError:
                return

    def send(self, msg):
        self.out.put(msg)

    def drop(self):
        self.out.put(None)

    def stop(self):
        self.alive = False
        self.srv.close()


class WithServers(unittest.TestCase):
    # a new server for each test: a Backoff cannot be ended for ten seconds, so one test would leave it for the next
    def setUp(self):
        if not find_binary():
            self.skipTest("no built program: run `cargo build`")
        self.server = Server()
        self.api = L.Client(self.server.url)
        self.api.scan(1)
        self.api.add_toy("SIM:00:00:00:00:01", "Edger")
        self.api.add_toy("SIM:00:00:00:00:02", "Hush2_17")
        self.api.connect("edger")
        self.api.connect("hush2-17")
        time.sleep(1.0)
        self.console = FakeConsole()
        self.proc = None

    def tearDown(self):
        if getattr(self, "proc", None):
            self.proc.terminate()
            self.proc.wait(10)
            self.proc.stdout.close()
        if getattr(self, "console", None):
            self.console.stop()
        if getattr(self, "server", None):
            self.server.stop()

    def start(self, *extra):
        self.proc = subprocess.Popen([sys.executable, os.path.join(HERE, "coyote_bridge.py"), "--coyote", self.console.url, "--url", self.server.url, *extra],
                                     stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        for _ in range(100):
            if self.console.connections:
                break
            time.sleep(0.05)
        time.sleep(0.3)

    def holds(self):
        return {t: self.api.toy(t).get("hold") and self.api.toy(t)["hold"]["kind"] for t in ("edger", "hush2-17")}

    def wait_for(self, want, secs=4):
        end = time.time() + secs
        while time.time() < end:
            if self.holds() == want:
                return True
            time.sleep(0.1)
        return self.holds() == want

    def test_a_press_on_the_coyote_holds_every_toy(self):
        self.start()
        self.console.send(state())
        time.sleep(0.3)
        self.assertEqual(self.holds(), {"edger": None, "hush2-17": None})
        self.console.send(tick(a="cooldown"))
        self.assertTrue(self.wait_for({"edger": "cooldown", "hush2-17": "cooldown"}), self.holds())
        self.console.send(tick(b="backoff"))
        self.assertTrue(self.wait_for({"edger": "backoff", "hush2-17": "backoff"}), self.holds())

    def test_a_hold_already_running_when_it_connects_is_left_alone(self):
        self.start()
        self.console.send(state(a="backoff"))
        self.console.send(tick(a="backoff"))
        time.sleep(1.0)
        self.assertEqual(self.holds(), {"edger": None, "hush2-17": None})

    def test_it_connects_again_and_does_not_press_what_it_finds_there(self):
        self.start()
        self.console.send(state())
        self.console.drop()
        end = time.time() + 12
        while self.console.connections < 2 and time.time() < end:
            time.sleep(0.2)
        self.assertGreaterEqual(self.console.connections, 2, "it did not come back")
        time.sleep(0.3)
        self.console.send(state(a="defer"))
        time.sleep(1.0)
        self.assertEqual(self.holds(), {"edger": None, "hush2-17": None}, "that Defer was there before it looked")
        self.console.send(tick(a="backoff"))
        self.assertTrue(self.wait_for({"edger": "backoff", "hush2-17": "backoff"}))

    def test_a_dry_run_presses_nothing(self):
        self.start("--dry-run")
        self.console.send(state())
        time.sleep(0.3)
        self.console.send(tick(a="backoff"))
        time.sleep(1.0)
        self.assertEqual(self.holds(), {"edger": None, "hush2-17": None})

    def test_it_says_so_when_the_toys_cannot_be_held_and_carries_on(self):
        self.api.disconnect("edger")
        self.api.disconnect("hush2-17")
        self.start()
        self.console.send(state())
        time.sleep(0.3)
        self.console.send(tick(a="defer"))
        time.sleep(1.0)
        self.assertIsNone(self.proc.poll(), "it must keep watching")
        self.api.connect("edger")
        self.api.connect("hush2-17")
        time.sleep(1.0)
        self.console.send(tick(a="cooldown"))
        self.assertTrue(self.wait_for({"edger": "cooldown", "hush2-17": "cooldown"}), "and still work once the toys are back")


if __name__ == "__main__":
    unittest.main(verbosity=2)
