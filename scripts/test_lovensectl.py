#!/usr/bin/env python3
"""Tests for lovensectl.py.

The first group needs nothing. The second starts the real server with simulated toys (`--sim`) on a free port, with a
temporary settings folder, so no Bluetooth, toy or file of yours is touched. It looks for the program in
$LOVENSE_BIN, then target/release, then target/debug; if there is none it skips those tests (build with `cargo build`).

    python3 scripts/test_lovensectl.py
"""
import contextlib
import io
import json
import os
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import types
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(HERE)
sys.path.insert(0, HERE)
import lovensectl as L  # noqa: E402


def find_binary():
    for p in (os.environ.get("LOVENSE_BIN"), os.path.join(ROOT, "target/release/lovense-webserver-direct"),
              os.path.join(ROOT, "target/debug/lovense-webserver-direct")):
        if p and os.path.isfile(p) and os.access(p, os.X_OK):
            return p
    return None


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Server:
    """The real program with two simulated toys, for as long as the test class needs it."""

    def __init__(self, bind="127.0.0.1"):
        self.dir = tempfile.mkdtemp(prefix="lovensectl-test-")
        self.port = free_port()
        self.url = "http://127.0.0.1:%d" % self.port
        self.proc = subprocess.Popen(
            [find_binary(), "--sim", "--config-dir", os.path.join(self.dir, "cfg"), "--log-dir", os.path.join(self.dir, "log"),
             "--port", str(self.port), "--bind", bind], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        api = L.Client(self.url)
        for _ in range(100):
            try:
                if api.health():
                    return
            except L.LovenseError:
                time.sleep(0.1)
        self.stop()
        raise RuntimeError("the test server did not start")

    def stop(self):
        self.proc.terminate()
        try:
            self.proc.wait(10)
        except subprocess.TimeoutExpired:
            self.proc.kill()
        shutil.rmtree(self.dir, ignore_errors=True)


# ---------------------------------------------------------------------------------------------------------------------
# Needs no server
# ---------------------------------------------------------------------------------------------------------------------


class Parsing(unittest.TestCase):
    def test_durations(self):
        for text, secs in (("90", 90), ("90s", 90), ("5m", 300), ("1h30m", 5400), ("1.5h", 5400), ("1:30", 90), ("1:30:00", 5400), (" 2 m ", 120),
                           ("1m30s", 90), ("0.5m", 30)):
            self.assertEqual(L.parse_duration(text), secs, text)

    def test_bad_durations(self):
        for text in ("", "abc", "1:2:3:4", "1:x", "-5", "0", "5x", "m"):
            with self.assertRaises(L.Usage, msg=text):
                L.parse_duration(text)

    def test_zero_length_is_allowed_only_for_a_session(self):
        for text in ("0", "off", "none", "forever", "until-stopped"):
            self.assertEqual(L.parse_duration(text, allow_zero=True), 0)

    def test_levels(self):
        self.assertEqual(L.parse_levels(["5"]), 5)
        self.assertEqual(L.parse_levels(["5", "3"]), [5, 3])
        self.assertEqual(L.parse_levels(["5,3"]), [5, 3])
        self.assertEqual(L.parse_levels(["5, 3 , 0"]), [5, 3, 0])
        self.assertEqual(L.parse_levels(["0"]), 0)
        self.assertEqual(L.parse_levels(7), 7)

    def test_bad_levels(self):
        for words in ([], ["x"], ["-1"], ["21"], ["5", "99"], ["1.5"], [""]):
            with self.assertRaises(L.Usage, msg=str(words)):
                L.parse_levels(words)

    def test_offsets(self):
        self.assertEqual([L.parse_offset(t) for t in ("+3", "-2", "0", "4")], [3, -2, 0, 4])
        with self.assertRaises(L.Usage):
            L.parse_offset("1.5")

    def test_items(self):
        self.assertEqual(L.parse_item("alternate:30"), ("alternate", 30, 0))
        self.assertEqual(L.parse_item("chase:2m:+2"), ("chase", 120, 2))
        self.assertEqual(L.parse_item("Slow build:90s:-1"), ("Slow build", 90, -1))
        for bad in ("alternate", ":30", "a:b", "a:30:x", "a:30:1:2"):
            with self.assertRaises(L.Usage, msg=bad):
                L.parse_item(bad)

    def test_fmt_ago(self):
        self.assertEqual([L.fmt_ago(x) for x in (0, 40, 60, 3599, 3600, 4200, 172799, 172800, 400000)],
                         ["0 s", "40 s", "1 min", "59 min", "1 h", "1 h 10 min", "47 h 59 min", "2 days", "4 days"])

    def test_fmt_time(self):
        self.assertEqual([L.fmt_time(x) for x in (0, 5, 65, 3600, 3725, None)], ["0:00", "0:05", "1:05", "1:00:00", "1:02:05", "0:00"])

    def test_unreached(self):
        reply = {"stopped": [{"toy": "a", "reached": True}, {"toy": "b", "reached": False}]}
        self.assertEqual(L.unreached(reply), ["b"])
        self.assertEqual(L.unreached({"stopped": []}), [])
        self.assertEqual(L.unreached({}), [])

    def test_toy_of(self):
        st = {"toys": [{"id": "a"}, {"id": "b"}]}
        self.assertEqual(L.toy_of(st, "b"), {"id": "b"})
        self.assertIsNone(L.toy_of(st, "c"))


class Addressing(unittest.TestCase):
    def setUp(self):
        self.saved = {k: os.environ.pop(k, None) for k in ("LOVENSE_URL", "LOVENSE_TOKEN", "LOVENSE_CONFIG_DIR")}
        self.tmp = tempfile.mkdtemp()
        os.environ["LOVENSE_CONFIG_DIR"] = self.tmp

    def tearDown(self):
        for k, v in self.saved.items():
            os.environ.pop(k, None)
            if v is not None:
                os.environ[k] = v
        shutil.rmtree(self.tmp, ignore_errors=True)

    def prefs(self, **kw):
        with open(os.path.join(self.tmp, "preferences.json"), "w") as f:
            json.dump(kw, f)

    def test_default(self):
        c = L.Client()
        self.assertEqual((c.url, c.token), (L.DEFAULT_URL, None))

    def test_the_port_and_token_come_from_preferences_when_no_address_is_given(self):
        self.prefs(port=4321, token="secret")
        c = L.Client()
        self.assertEqual((c.url, c.token), ("http://127.0.0.1:4321", "secret"))

    def test_the_local_token_is_never_sent_to_another_server(self):
        self.prefs(port=4321, token="secret")
        c = L.Client("http://other.example:4100")
        self.assertEqual((c.url, c.token), ("http://other.example:4100", None))
        os.environ["LOVENSE_URL"] = "http://elsewhere:1"
        self.assertIsNone(L.Client().token)

    def test_arguments_beat_the_environment_beat_preferences(self):
        self.prefs(port=4321, token="from-file")
        os.environ["LOVENSE_URL"] = "http://env:1"
        os.environ["LOVENSE_TOKEN"] = "from-env"
        self.assertEqual((L.Client().url, L.Client().token), ("http://env:1", "from-env"))
        c = L.Client("http://arg:2", "from-arg")
        self.assertEqual((c.url, c.token), ("http://arg:2", "from-arg"))

    def test_the_address_is_tidied(self):
        for given in ("localhost:4100", "http://localhost:4100/", "http://localhost:4100/api/v1", "http://localhost:4100/api/v1/"):
            self.assertEqual(L.Client(given).url, "http://localhost:4100", given)

    def test_unreadable_preferences_are_ignored(self):
        with open(os.path.join(self.tmp, "preferences.json"), "w") as f:
            f.write("{ not json")
        self.assertEqual(L.Client().url, L.DEFAULT_URL)


class Errors(unittest.TestCase):
    def test_api_error_carries_its_parts(self):
        e = L.Client._api_error(409, b'{"error": {"code": "link_lost", "message": "Edger is not connected", "toy": "edger"}}')
        self.assertEqual((e.status, e.code, e.message, e.extra), (409, "link_lost", "Edger is not connected", {"toy": "edger"}))

    def test_a_reply_that_is_not_the_error_shape_still_gives_an_error(self):
        e = L.Client._api_error(500, b"<html>oops</html>")
        self.assertEqual((e.status, e.code), (500, "http_500"))

    def test_exit_codes(self):
        cases = [
            (L.ApiError(422, "invalid", "x"), L.EXIT_USAGE), (L.ApiError(404, "not_found", "x"), L.EXIT_USAGE),
            (L.ApiError(401, "unauthorized", "x"), L.EXIT_USAGE), (L.ApiError(422, "unsupported_pattern", "x"), L.EXIT_USAGE),
            (L.ApiError(409, "link_lost", "x"), L.EXIT_FAILED), (L.ApiError(409, "in_use", "x"), L.EXIT_FAILED),
            (L.ApiError(409, "empty", "x"), L.EXIT_FAILED), (L.ApiError(502, "connect_failed", "x"), L.EXIT_FAILED),
            (L.ApiError(500, "internal", "x"), L.EXIT_FAILED), (L.ServerUnreachable("x"), L.EXIT_NO_SERVER),
            (L.StopNotReached(["a"]), L.EXIT_NOT_STOPPED), (L.Usage("x"), L.EXIT_USAGE), (L.Refused("x"), L.EXIT_USAGE),
            (L.WaitTimeout("x"), L.EXIT_FAILED), (L.LovenseError("x"), L.EXIT_FAILED),
        ]
        for err, code in cases:
            self.assertEqual(L.explain(err)[1], code, repr(err))

    def test_messages_say_what_to_do(self):
        self.assertIn("--token", L.explain(L.ApiError(401, "unauthorized", "no"))[0])
        self.assertIn("may still be running", L.explain(L.ApiError(409, "link_lost", "gone"))[0])
        self.assertIn("may still be running", L.explain(L.StopNotReached(["a"]))[0])

    def test_nothing_listening_is_server_unreachable(self):
        port = free_port()
        with self.assertRaises(L.ServerUnreachable):
            L.Client("http://127.0.0.1:%d" % port, timeout=2).health()

    def test_unreachable_server_gives_exit_3_on_the_command_line(self):
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            code = L.main(["--url", "http://127.0.0.1:%d" % free_port(), "status"])
        self.assertEqual(code, L.EXIT_NO_SERVER)
        self.assertIn("Is the server running", err.getvalue())

    def test_safely_with_no_server_warns_and_does_not_hide_the_blocks_own_error(self):
        api = L.Client("http://127.0.0.1:%d" % free_port(), timeout=2)
        warnings = []
        with self.assertRaises(ValueError):
            with api.safely(warn=warnings.append):
                raise ValueError("the script's own mistake")
        self.assertEqual(len(warnings), 1)
        self.assertIn("could NOT send the final stop", warnings[0])

    def test_safely_with_no_server_raises_when_the_block_was_fine(self):
        api = L.Client("http://127.0.0.1:%d" % free_port(), timeout=2)
        with self.assertRaises(L.ServerUnreachable):
            with api.safely(warn=lambda m: None):
                pass


# ---------------------------------------------------------------------------------------------------------------------
# Needs the program (with simulated toys)
# ---------------------------------------------------------------------------------------------------------------------


@unittest.skipUnless(find_binary(), "no lovense-webserver-direct program found: run `cargo build` first")
class WithServer(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = Server()
        cls.api = L.Client(cls.server.url)

    @classmethod
    def tearDownClass(cls):
        cls.server.stop()

    def setUp(self):
        # every test starts from the same place: both toys known, connected and stopped, empty playlists
        api = self.api
        if not api.toys():
            api.scan(1)
            api.add_toy("SIM:00:00:00:00:01", "Edger")
            api.add_toy("SIM:00:00:00:00:02", "Hush2_17")
        for t in api.toys():
            if t["link"] != "connected":
                api.connect(t["id"])
            api.set_playlist(t["id"], [])
        api.stop_all()
        api.set_length(0)

    def cli(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = L.main(["--url", self.server.url] + list(argv))
        return code, out.getvalue(), err.getvalue()


class Library_(WithServer):
    def test_info_health_state(self):
        self.assertEqual(self.api.info()["apiVersion"], 1)
        self.assertTrue(self.api.health())
        self.assertEqual({t["id"] for t in self.api.state()["toys"]}, {"edger", "hush2-17"})

    def test_find_toy_by_id_name_and_prefix(self):
        for ref in ("edger", "Edger", "EDG", "hush2-17", "hush"):
            self.assertIn(self.api.find_toy(ref)["id"], ("edger", "hush2-17"))
        self.assertEqual(self.api.find_toy("hush")["id"], "hush2-17")
        with self.assertRaises(L.Usage) as cm:
            self.api.find_toy("nobody")
        self.assertIn("edger", str(cm.exception))

    def test_base_and_clamping_and_stop(self):
        r = self.api.base("edger", [4, 6])
        self.assertEqual((r["applied"], r["clamped"]), ([4, 6], False))
        self.assertEqual(self.api.toy("edger")["base"], [4, 6])
        self.api.patch_toy("edger", max_level=5)
        r = self.api.base("edger", 9)
        self.assertEqual((r["applied"], r["clamped"]), ([5, 5], True))
        self.api.patch_toy("edger", max_level=20)
        reply = self.api.stop("edger")
        self.assertEqual(reply, {"stopped": [{"toy": "edger", "reached": True}]})
        self.assertEqual(self.api.toy("edger")["base"], [0, 0])

    def test_run_ends_by_itself(self):
        self.api.run("hush2-17", 3, 1)
        self.assertEqual(self.api.toy("hush2-17")["activity"], "run")
        st = self.api.wait_until(lambda s: L.toy_of(s, "hush2-17")["activity"] == "idle", timeout=10)
        self.assertEqual(L.toy_of(st, "hush2-17")["output"], [0])

    def test_errors_carry_the_code_and_extra_fields(self):
        with self.assertRaises(L.ApiError) as cm:
            self.api.set_playlist("edger", [{"pat": "slow-build", "dur": 10, "level": 0}])
        self.assertEqual((cm.exception.status, cm.exception.code), (422, "unsupported_pattern"))
        with self.assertRaises(L.ApiError) as cm:
            self.api.toy("nobody")
        self.assertEqual(cm.exception.code, "not_found")
        with self.assertRaises(L.ApiError) as cm:
            self.api.play("hush2-17")
        self.assertEqual(cm.exception.code, "empty")

    def test_auto_connect_is_saved_per_toy(self):
        self.assertTrue(self.api.toy("edger")["autoConnect"])
        self.assertFalse(self.api.patch_toy("edger", auto_connect=False)["autoConnect"])
        self.assertFalse(self.api.toys()[0]["autoConnect"])
        self.assertEqual(self.api.toy("edger")["link"], "connected")              # a connected toy is left alone
        self.assertTrue(self.api.patch_toy("edger", auto_connect=True)["autoConnect"])
        with self.assertRaises(L.ApiError):
            self.api.request("PATCH", "/toys/edger", body={"autoConnect": "yes"})

    def test_playlist_editing_and_transport(self):
        a = self.api
        a.set_playlist("edger", [{"pat": "alternate", "dur": 20, "level": 0}, {"pat": "chase", "dur": 15, "level": 2}], "once")
        a.add_item("edger", "undertow", 10, -1)
        a.patch_item("edger", 0, dur=25)
        a.move_item("edger", 2, 0)
        pl = a.playlist("edger")
        self.assertEqual([(i["pat"], i["dur"], i["level"]) for i in pl["items"]], [("undertow", 10, -1), ("alternate", 25, 0), ("chase", 15, 2)])
        self.assertEqual(pl["mode"], "once")
        a.set_mode("edger", "shuffle")
        self.assertEqual(a.playlist("edger")["mode"], "shuffle")
        self.assertEqual(a.play("edger")["status"], "playing")
        self.assertEqual(a.pause("edger")["status"], "paused")
        self.assertEqual(a.jump("edger", 2)["index"], 2)
        a.delete_item("edger", 0)
        self.assertEqual(len(a.playlist("edger")["items"]), 2)
        a.stop("edger")
        self.assertEqual(a.playlist("edger")["status"], "stopped")

    def test_session(self):
        a = self.api
        a.set_playlist("edger", [{"pat": "alternate", "dur": 20, "level": 0}])
        a.set_length(600)
        a.base("edger", 3)
        self.assertEqual(a.start_session()["status"], "running")
        self.assertEqual(a.toy("edger")["activity"], "playlist")
        self.assertEqual(a.toy("hush2-17")["activity"], "idle")
        self.assertEqual(a.pause_session()["status"], "paused")
        reply = a.stop_session()
        self.assertEqual(L.unreached(reply), [])
        self.assertEqual(a.session()["status"], "stopped")

    def test_session_with_nothing_to_play_is_refused(self):
        with self.assertRaises(L.ApiError) as cm:
            self.api.start_session()
        self.assertEqual(cm.exception.code, "empty")

    def test_saving_and_loading(self):
        a = self.api
        a.set_playlist("edger", [{"pat": "alternate", "dur": 20, "level": 1}])
        a.base("edger", 4)
        slug = a.save_playlist("edger", "Evening", replace=True)["slug"]
        self.assertEqual(slug, "evening")
        self.assertIn("evening", [i["slug"] for i in a.library("playlists")])
        a.set_playlist("edger", [])
        self.assertEqual(len(a.load_playlist("evening", "edger")["items"]), 1)
        self.assertEqual(a.playlist("edger")["status"], "stopped")      # loading never starts anything
        s = a.save_session("Night", replace=True)["slug"]
        a.stop_all()
        a.load_session(s)
        self.assertEqual(a.toy("edger")["base"], [4, 4])
        self.assertEqual(a.toy("edger")["activity"], "idle")
        with self.assertRaises(L.ApiError) as cm:
            a.delete("patterns", "alternate")
        self.assertEqual(cm.exception.code, "in_use")
        a.delete("sessions", s)
        a.set_playlist("edger", [])
        a.delete("playlists", "evening")

    def test_import_put_get_delete(self):
        a = self.api
        csv = b"time,level\n0,0\n1,50\n2,100\n3,50\n"
        r = a.import_file("waveforms", csv, "csv", "Swell")
        self.assertEqual(r["waveforms"], ["swell"])
        with self.assertRaises(L.ApiError) as cm:
            a.import_file("waveforms", csv, "csv", "Swell")
        self.assertEqual(cm.exception.code, "conflict")
        a.import_file("waveforms", csv, "csv", "Swell", replace=True)
        wf = a.get("waveforms", "swell")
        self.assertEqual(wf["name"], "Swell")
        wf["name"] = "Swell 2"
        a.put("waveforms", "swell", wf)
        self.assertEqual(a.get("waveforms", "swell")["name"], "Swell 2")
        self.assertEqual(a.import_file("patterns", csv, "csv", "Swell pat")["pattern"], "swell-pat")
        with self.assertRaises(L.ApiError) as cm:
            a.import_file("waveforms", b"nonsense", "csv", "Bad")
        self.assertEqual(cm.exception.code, "invalid_file")
        a.delete("patterns", "swell-pat")
        a.delete("waveforms", "swell-pat")
        a.delete("waveforms", "swell")
        self.assertNotIn("swell", [i["slug"] for i in a.library("waveforms")])

    def test_settings(self):
        a = self.api
        r = a.patch_settings(ui={"theme": "dark"}, safety={"keepAwake": False})
        self.assertEqual((r["ui"]["theme"], r["safety"]["keepAwake"], r["restartNeeded"]), ("dark", False, False))
        self.assertTrue(a.patch_settings(port=4100)["restartNeeded"])
        with self.assertRaises(L.ApiError) as cm:
            a.patch_settings(ui={"nonsense": 1})
        self.assertEqual(cm.exception.code, "invalid")
        a.patch_settings(ui={"theme": "system"}, safety={"keepAwake": True})
        self.assertIn("preferences", a.paths())

    def test_events_start_with_the_whole_state(self):
        first = next(iter(self.api.events()))
        self.assertEqual(first.name, "state")
        self.assertEqual({t["id"] for t in first.data["toys"]}, {"edger", "hush2-17"})

    def test_events_show_changes_and_ticks(self):
        names = []
        outputs = []
        self.api.base("edger", 3)
        self.api.set_playlist("edger", [{"pat": "steady", "dur": 30, "level": 0}])
        self.api.play("edger")
        for ev in self.api.events():
            names.append(ev.name)
            if ev.name == "tick":
                outputs.append(ev.data)
            if len(outputs) >= 2:
                break
        self.assertIn("state", names)
        self.assertEqual(len(outputs), 2)
        self.api.stop_all()

    def test_wait_until_times_out(self):
        with self.assertRaises(L.WaitTimeout):
            self.api.wait_until(lambda s: False, timeout=1)

    def test_wait_until_wakes_for_a_change_from_elsewhere(self):
        import threading
        threading.Timer(0.5, lambda: self.api.base("edger", 2)).start()
        st = self.api.wait_until(lambda s: L.toy_of(s, "edger")["base"] == [2, 2], timeout=10)
        self.assertEqual(L.toy_of(st, "edger")["base"], [2, 2])
        self.api.stop_all()

    def test_safely_stops_when_the_block_ends(self):
        with self.api.safely():
            self.api.base("edger", 3)
            self.api.run("hush2-17", 3, 30)
        st = self.api.state()
        self.assertEqual([t["activity"] for t in st["toys"]], ["idle", "idle"])
        self.assertEqual(L.toy_of(st, "edger")["base"], [0, 0])

    def test_safely_stops_when_the_block_fails_and_keeps_its_error(self):
        with self.assertRaises(RuntimeError):
            with self.api.safely():
                self.api.run("edger", 3, 30)
                raise RuntimeError("boom")
        self.assertEqual(self.api.toy("edger")["activity"], "idle")

    def test_safely_stops_on_ctrl_c(self):
        with self.assertRaises(KeyboardInterrupt):
            with self.api.safely():
                self.api.run("edger", 3, 30)
                raise KeyboardInterrupt
        self.assertEqual(self.api.toy("edger")["activity"], "idle")

    def test_safely_only_for_some_toys(self):
        self.api.run("hush2-17", 3, 30)
        with self.api.safely(["edger"]):
            self.api.run("edger", 3, 30)
        self.assertEqual(self.api.toy("edger")["activity"], "idle")
        self.assertEqual(self.api.toy("hush2-17")["activity"], "run")
        self.api.stop_all()

    def test_safely_says_when_a_stop_did_not_reach_a_toy(self):
        self.api.disconnect("hush2-17")
        warnings = []
        with self.assertRaises(L.StopNotReached) as cm:
            with self.api.safely(warn=warnings.append):
                self.api.run("edger", 3, 30)
        self.assertEqual(cm.exception.toys, ["hush2-17"])
        self.assertEqual(len(warnings), 1)
        self.assertIn("hush2-17", warnings[0])
        self.assertEqual(self.api.toy("edger")["activity"], "idle")


class CommandLine(WithServer):
    def test_status(self):
        code, out, _ = self.cli("status")
        self.assertEqual(code, 0)
        self.assertIn("Edger (edger)", out)
        self.assertIn("Hush2_17", out)

    def test_options_work_before_and_after_the_command(self):
        for argv in (["--json", "status"], ["status", "--json"]):
            code, out, _ = self.cli(*argv)
            self.assertEqual(code, 0)
            self.assertEqual({t["id"] for t in json.loads(out)["toys"]}, {"edger", "hush2-17"})

    def test_a_toy_can_be_named_by_a_prefix(self):
        code, out, _ = self.cli("base", "ed", "3,4")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.api.toy("edger")["base"], [3, 4])
        self.assertIn("3,4", out)

    def test_a_high_level_needs_yes(self):
        code, _, err = self.cli("base", "edger", "15")
        self.assertEqual(code, L.EXIT_USAGE)
        self.assertIn("--yes", err)
        self.assertEqual(self.api.toy("edger")["base"], [0, 0])
        code, _, _ = self.cli("base", "edger", "15", "--yes")
        self.assertEqual(code, 0)
        self.assertEqual(self.api.toy("edger")["base"], [15, 15])

    def test_a_level_over_20_is_a_usage_error(self):
        self.assertEqual(self.cli("base", "edger", "21")[0], L.EXIT_USAGE)
        self.assertEqual(self.cli("run", "edger", "x", "5s")[0], L.EXIT_USAGE)

    def test_an_unknown_toy_is_a_usage_error_that_lists_the_known_ones(self):
        code, _, err = self.cli("base", "nobody", "3")
        self.assertEqual(code, L.EXIT_USAGE)
        self.assertIn("edger", err)

    def test_playlist_set_and_show(self):
        code, out, _ = self.cli("playlist", "set", "edger", "--mode", "once", "alternate:20", "chase:15:+2")
        self.assertEqual(code, 0, out)
        pl = self.api.playlist("edger")
        self.assertEqual((pl["mode"], [(i["pat"], i["dur"], i["level"]) for i in pl["items"]]), ("once", [("alternate", 20, 0), ("chase", 15, 2)]))
        self.assertEqual(pl["status"], "stopped")
        code, out, _ = self.cli("playlist", "show", "edger")
        self.assertIn("1. alternate", out)
        self.assertIn("level +2", out)

    def test_a_pattern_can_be_named_by_its_name_or_the_start_of_it(self):
        self.assertEqual(self.cli("playlist", "add", "edger", "Alternate", "10s")[0], 0)
        self.assertEqual(self.cli("playlist", "add", "edger", "unde", "10s")[0], 0)
        self.assertEqual([i["pat"] for i in self.api.playlist("edger")["items"]], ["alternate", "undertow"])

    def test_a_pattern_the_toy_cannot_do_is_refused(self):
        code, _, err = self.cli("playlist", "add", "edger", "slow-build", "10")
        self.assertEqual(code, L.EXIT_USAGE)
        self.assertIn("unsupported_pattern", err)

    def test_playlist_set_from_a_file(self):
        path = os.path.join(self.server.dir, "items.json")
        with open(path, "w") as f:
            json.dump({"mode": "shuffle", "items": [{"pat": "alternate", "dur": 12, "level": 1}]}, f)
        self.assertEqual(self.cli("playlist", "set", "edger", "--file", path)[0], 0)
        pl = self.api.playlist("edger")
        self.assertEqual((pl["mode"], pl["items"][0]["dur"]), ("shuffle", 12))

    def test_item_numbers_start_at_one(self):
        self.cli("playlist", "set", "edger", "alternate:20", "chase:15")
        self.assertEqual(self.cli("playlist", "remove", "edger", "1")[0], 0)
        self.assertEqual([i["pat"] for i in self.api.playlist("edger")["items"]], ["chase"])
        self.assertEqual(self.cli("playlist", "remove", "edger", "0")[0], L.EXIT_USAGE)

    def test_play_and_pause_work_with_and_without_the_playlist_word(self):
        self.cli("playlist", "set", "edger", "alternate:20")
        self.assertEqual(self.cli("play", "edger")[0], 0)
        self.assertEqual(self.api.playlist("edger")["status"], "playing")
        self.assertEqual(self.cli("playlist", "pause", "edger")[0], 0)
        self.assertEqual(self.api.playlist("edger")["status"], "paused")
        self.cli("stop")

    def test_play_with_nothing_in_the_playlist_exits_1(self):
        code, _, err = self.cli("play", "hush")
        self.assertEqual(code, L.EXIT_FAILED)
        self.assertIn("empty", err)

    def test_session_start_and_stop(self):
        self.cli("playlist", "set", "edger", "alternate:20")
        self.cli("session", "length", "10m")
        code, out, _ = self.cli("session", "start")
        self.assertEqual(code, 0, out)
        self.assertIn("Edger", out)
        self.assertIn("left out", out)                     # the Hush has nothing to play
        self.assertEqual(self.api.session()["status"], "running")
        code, out, _ = self.cli("session", "stop")
        self.assertEqual(code, 0)
        self.assertIn("edger: stopped", out)
        self.assertEqual(self.api.session()["length"], 600)

    def test_session_length_until_stopped(self):
        self.assertEqual(self.cli("session", "length", "90m")[0], 0)
        self.assertEqual(self.api.session()["length"], 5400)
        self.assertEqual(self.cli("session", "length", "0")[0], 0)
        self.assertEqual(self.api.session()["length"], 0)
        self.assertEqual(self.cli("session", "length", "9h")[0], L.EXIT_USAGE)

    def test_stop_exit_status_4_when_a_toy_was_not_reached(self):
        self.api.disconnect("hush2-17")
        code, out, err = self.cli("stop")
        self.assertEqual(code, L.EXIT_NOT_STOPPED)
        self.assertIn("edger: stopped", out)
        self.assertIn("NOT REACHED", out)
        self.assertIn("may still be running", err)

    def test_stop_one_toy_by_name(self):
        self.api.run("edger", 3, 30)
        self.api.run("hush2-17", 3, 30)
        code, out, _ = self.cli("stop", "edger")
        self.assertEqual(code, 0)
        self.assertEqual(self.api.toy("edger")["activity"], "idle")
        self.assertEqual(self.api.toy("hush2-17")["activity"], "run")
        self.api.stop_all()

    def test_run_wait_returns_when_finished(self):
        t = time.monotonic()
        code, out, _ = self.cli("run", "hush", "3", "2s", "--wait")
        self.assertEqual(code, 0, out)
        self.assertGreaterEqual(time.monotonic() - t, 1.5)
        self.assertEqual(self.api.toy("hush2-17")["activity"], "idle")

    def test_connect_and_disconnect(self):
        self.assertEqual(self.cli("disconnect", "hush")[0], 0)
        self.assertEqual(self.api.toy("hush2-17")["link"], "disconnected")
        code, out, _ = self.cli("connect", "hush")
        self.assertEqual(code, 0, out)
        self.assertIn("connected", out)
        self.assertEqual(self.api.toy("hush2-17")["link"], "connected")

    def test_a_busy_toy_is_not_disconnected_without_yes(self):
        self.api.run("hush2-17", 3, 30)
        code, _, err = self.cli("disconnect", "hush")
        self.assertEqual(code, L.EXIT_USAGE)
        self.assertEqual(self.api.toy("hush2-17")["link"], "connected")
        self.api.stop_all()

    def test_resume_is_set_for_each_toy_and_turning_it_on_needs_yes(self):
        self.assertFalse(self.api.toy("edger")["resume"]["on"])
        code, out, _ = self.cli("resume", "edger")
        self.assertIn("stays stopped", out)
        self.assertEqual(self.cli("resume", "edger", "on")[0], L.EXIT_USAGE, "it loosens a safety rule")
        self.assertFalse(self.api.toy("edger")["resume"]["on"])
        code, out, _ = self.cli("resume", "edger", "on", "--within", "30", "--ramp", "2", "--yes")
        self.assertEqual(code, 0)
        self.assertEqual(self.api.toy("edger")["resume"], {"on": True, "withinSecs": 30, "rampSecs": 2})
        self.assertIn("within 30 s", self.cli("status")[1])
        self.assertFalse(self.api.toy("hush2-17")["resume"]["on"], "the other toy is not changed")
        self.assertEqual(self.cli("resume", "edger", "--ramp", "9")[0], 0, "a number alone needs no --yes")
        self.assertEqual(self.api.toy("edger")["resume"]["rampSecs"], 9)
        self.assertNotEqual(self.cli("resume", "edger", "--within", "0")[0], 0)
        self.assertEqual(self.cli("resume", "edger", "off")[0], 0)
        self.assertFalse(self.api.toy("edger")["resume"]["on"])

    def test_auto_command(self):
        code, out, _ = self.cli("auto", "edger")
        self.assertIn("connected by itself", out)
        self.assertEqual(self.cli("auto", "edger", "off")[0], 0)
        self.assertFalse(self.api.toy("edger")["autoConnect"])
        code, out, _ = self.cli("status")
        self.assertIn("not connected by itself", out)
        self.assertIn("only connected when you ask", self.cli("auto", "edger")[1])
        self.assertEqual(self.cli("auto", "edger", "on")[0], 0)
        self.assertTrue(self.api.toy("edger")["autoConnect"])
        self.assertEqual(self.cli("auto", "edger", "maybe")[0], L.EXIT_USAGE)

    def test_rename_and_max(self):
        self.assertEqual(self.cli("rename", "hush", "Buzzer")[0], 0)
        self.assertEqual(self.api.toy("hush2-17")["name"], "Buzzer")
        self.cli("rename", "buzzer", "Hush2_17")
        self.assertEqual(self.cli("max", "edger", "8")[0], 0)
        self.assertEqual(self.api.toy("edger")["maxLevel"], 8)
        self.cli("max", "edger", "20")

    def test_library_commands(self):
        code, out, _ = self.cli("library", "list", "patterns")
        self.assertIn("alternate", out)
        csv = os.path.join(self.server.dir, "wave.csv")
        with open(csv, "w") as f:
            f.write("time,level\n0,0\n1,60\n2,100\n3,40\n")
        self.assertEqual(self.cli("library", "import", "waveforms", csv)[0], 0)
        code, out, _ = self.cli("library", "show", "waveforms", "wave")
        self.assertEqual(json.loads(out)["name"], "wave")
        self.assertEqual(self.cli("library", "import", "waveforms", csv)[0], L.EXIT_FAILED)       # already there
        self.assertEqual(self.cli("library", "import", "waveforms", csv, "--replace")[0], 0)
        self.assertEqual(self.cli("library", "delete", "waveforms", "wave")[0], 0)
        self.assertEqual(self.cli("library", "show", "waveforms", "wave")[0], L.EXIT_USAGE)       # not_found

    def test_save_and_load_a_playlist_and_a_session_by_command(self):
        self.cli("playlist", "set", "edger", "alternate:20:+1")
        self.assertEqual(self.cli("playlist", "save", "edger", "Cli list", "--replace")[0], 0)
        self.cli("playlist", "clear", "edger")
        self.assertEqual(self.cli("playlist", "load", "edger", "cli-list")[0], 0)
        self.assertEqual(self.api.playlist("edger")["items"][0]["level"], 1)
        self.assertEqual(self.cli("session", "save", "Cli night", "--replace")[0], 0)
        self.assertEqual(self.cli("session", "load", "cli-night")[0], 0)
        self.cli("library", "delete", "sessions", "cli-night")
        self.cli("playlist", "clear", "edger")
        self.cli("library", "delete", "playlists", "cli-list")

    def test_settings_commands(self):
        self.assertEqual(self.cli("settings", "set", "theme", "dark")[0], 0)
        self.assertEqual(self.api.settings()["ui"]["theme"], "dark")
        self.assertEqual(self.cli("settings", "set", "keepAwake", "off")[0], 0)
        self.assertFalse(self.api.settings()["safety"]["keepAwake"])
        self.assertEqual(self.cli("settings", "set", "keepAwake", "maybe")[0], L.EXIT_USAGE)
        self.assertEqual(self.cli("settings", "set", "colour", "red")[0], L.EXIT_USAGE)
        code, _, err = self.cli("settings", "set", "bind", "wifi")
        self.assertEqual((code, "--yes" in err), (L.EXIT_USAGE, True))
        self.cli("settings", "set", "theme", "system")
        self.cli("settings", "set", "keepAwake", "on")
        self.assertEqual(self.cli("paths")[0], 0)

    def test_wait_commands(self):
        self.api.run("hush2-17", 3, 1)
        code, out, _ = self.cli("wait", "hush", "idle", "--timeout", "10")
        self.assertEqual(code, 0, out)
        self.assertEqual(self.cli("wait", "hush", "playing", "--timeout", "1")[0], L.EXIT_FAILED)
        self.assertEqual(self.cli("session", "wait", "stopped", "--timeout", "5")[0], 0)

    def test_watch_ends_after_a_count(self):
        code, out, _ = self.cli("watch", "--count", "1")
        self.assertEqual(code, 0)
        self.assertTrue(out.startswith("state:"))
        code, out, _ = self.cli("--json", "watch", "--count", "1")
        self.assertEqual(json.loads(out.splitlines()[0])["event"], "state")

    def test_info(self):
        code, out, _ = self.cli("info")
        self.assertEqual(code, 0)
        self.assertIn("lovense-webserver-direct", out)

    def test_every_command_has_help(self):
        for argv in (["--help"], ["playlist", "--help"], ["session", "--help"], ["library", "--help"], ["settings", "--help"], ["run", "--help"]):
            with self.assertRaises(SystemExit) as cm, contextlib.redirect_stdout(io.StringIO()):
                L.main(argv)
            self.assertEqual(cm.exception.code, 0, argv)


class WithToken(unittest.TestCase):
    @unittest.skipUnless(find_binary(), "no lovense-webserver-direct program found: run `cargo build` first")
    def test_a_server_with_a_token(self):
        server = Server()
        try:
            open_api = L.Client(server.url)
            open_api.patch_settings(token="s3cret")
            self.assertTrue(open_api.health())                         # /health is always open
            with self.assertRaises(L.ApiError) as cm:
                open_api.state()
            self.assertEqual((cm.exception.status, cm.exception.code), (401, "unauthorized"))
            with self.assertRaises(L.ApiError):
                L.Client(server.url, "wrong").state()
            authed = L.Client(server.url, "s3cret")
            self.assertEqual(authed.state()["toys"], [])
            self.assertEqual(next(iter(authed.events())).name, "state")      # the event stream sends the token too
            with self.assertRaises(L.ApiError):
                next(iter(open_api.events()))
            err = io.StringIO()
            with contextlib.redirect_stderr(err):
                code = L.main(["--url", server.url, "status"])
            self.assertEqual(code, L.EXIT_USAGE)
            self.assertIn("--token", err.getvalue())
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(L.main(["--url", server.url, "--token", "s3cret", "status"]), 0)
        finally:
            server.stop()


@unittest.skipUnless(find_binary(), "no lovense-webserver-direct program found: run `cargo build` first")
class Holds(unittest.TestCase):
    """Backoff, Defer and Cooldown. A Backoff cannot be cleared quickly, so each test has its own server."""

    def setUp(self):
        self.server = Server()
        self.api = api = L.Client(self.server.url)
        api.scan(1)
        api.add_toy("SIM:00:00:00:00:02", "Hush2_17")
        api.connect("hush2-17")
        api.base("hush2-17", 8)

    def tearDown(self):
        self.server.stop()

    def cli(self, *argv):
        out, err = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
            code = L.main(["--url", self.server.url] + list(argv))
        return code, out.getvalue(), err.getvalue()

    def test_backoff_is_pressed_once_and_cannot_be_ended_at_once(self):
        code, out, _ = self.cli("backoff")
        self.assertEqual((code, "Backoff on hush2-17" in out), (0, True), out)
        code, out, _ = self.cli("backoff")
        self.assertEqual((code, "nothing changed on hush2-17" in out), (0, True), out)
        self.assertIn("held by Backoff", self.cli("status")[1])
        code, _, err = self.cli("end-early")
        self.assertEqual((code, "at least 10 s" in err), (L.EXIT_USAGE, True), err)
        code, _, err = self.cli("run", "hush", "5", "5s")
        self.assertEqual((code, "held by Backoff" in err), (L.EXIT_FAILED, True), err)
        self.assertEqual(self.cli("base", "hush", "9")[0], L.EXIT_FAILED)
        self.assertEqual(self.cli("base", "hush", "3")[0], 0)

    def test_a_stronger_hold_takes_over_and_can_be_ended(self):
        self.assertIn("2 below the current level", self.cli("defer", "hush")[1])
        self.assertIn("Cooldown on hush2-17", self.cli("cooldown")[1])
        self.assertIn("Cooldown is already in effect", self.cli("defer")[1])
        self.assertEqual(self.api.toy("hush2-17")["hold"]["kind"], "cooldown")
        code, out, _ = self.cli("end-early", "hush")
        self.assertEqual((code, "ended early on hush2-17" in out), (0, True), out)
        code, _, err = self.cli("end-early")
        self.assertEqual((code, "on its way back" in err), (L.EXIT_USAGE, True), err)

    def test_nothing_to_end_and_no_toy_connected(self):
        self.assertIn("nothing is held", self.cli("end-early")[2])
        self.api.disconnect("hush2-17")
        code, _, err = self.cli("cooldown")
        self.assertEqual((code, "no toy is connected" in err), (L.EXIT_FAILED, True), err)

    def test_settings(self):
        self.assertIn("2 below", self.cli("holds")[1])
        for argv in (("dir", "above"), ("amount", "5"), ("dur", "2m"), ("cool", "180")):
            self.assertEqual(self.cli("holds", *argv)[0], 0, argv)
        self.assertEqual(self.api.hold_settings(), {"dir": "above", "amount": 5, "dur": 120, "cool": 180})
        for argv in (("amount", "6"), ("dur", "3m"), ("cool", "100"), ("dir", "up"), ("amount",)):
            self.assertEqual(self.cli("holds", *argv)[0], L.EXIT_USAGE, argv)

    def test_a_defer_that_would_raise_a_high_level_needs_yes(self):
        self.api.set_hold_settings(dir="above", amount=5)
        self.api.base("hush2-17", 10)
        code, _, err = self.cli("defer")
        self.assertEqual((code, "--yes" in err), (L.EXIT_USAGE, True), err)
        self.assertEqual(self.cli("--yes", "defer")[0], 0)

class Safety(unittest.TestCase):
    """The watchdog's settings, and the check before a session starts."""

    def test_what_the_status_says_about_a_toy_that_has_gone_quiet(self):
        toy = {"id": "e", "name": "Edger", "link": "connected", "model": "edge", "maxLevel": 20, "base": [0, 0]}
        self.assertNotIn("NOT ANSWERING", L.toy_summary(dict(toy, watchdog={"state": "ok"})))
        self.assertIn("NOT ANSWERING for 12 s, being reconnected", L.toy_summary(dict(toy, watchdog={"state": "reconnecting", "silentSecs": 12})))
        self.assertIn("NOT ANSWERING for 31 s: SWITCH IT OFF with its own button", L.toy_summary(dict(toy, watchdog={"state": "emergency", "silentSecs": 31})))

    def test_the_settings(self):
        server = Server()
        try:
            api = L.Client(server.url)
            cli = lambda *a: Holds.cli(types.SimpleNamespace(server=server), *a)  # noqa: E731
            self.assertEqual((api.settings()["safety"]["silentSecs"], api.settings()["safety"]["escalateSecs"]), (10, 30))
            self.assertIn("silentSecs set", cli("settings", "set", "silentSecs", "2")[1])
            self.assertEqual(api.settings()["safety"]["silentSecs"], 6, "the server keeps it in range")
            self.assertEqual(cli("settings", "set", "escalateSecs", "soon")[0], L.EXIT_USAGE)
            self.assertEqual(api.settings()["log"], {"maxTotalMb": 100, "maxFileMb": 10, "eventsFile": "~/.denial/lovense-events.jsonl", "placementFile": "~/.denial/placement_session_metadata.json"})
            out = cli("settings", "set", "eventsFile", "/somewhere/else.jsonl")
            self.assertIn("eventsFile set", out[1])
            self.assertIn("restart the server", out[1])
            self.assertEqual(api.settings()["log"]["eventsFile"], "/somewhere/else.jsonl")
        finally:
            server.stop()

    def test_a_session_is_refused_while_the_program_is_open_to_the_network_with_no_token(self):
        server = Server(bind="0.0.0.0")
        try:
            api = L.Client(server.url)
            api.scan(1)
            api.add_toy("SIM:00:00:00:00:02", "Hush2_17")
            api.connect("hush2-17")
            pat = next(p["slug"] for p in api.library("patterns") if "hush" in api.get("patterns", p["slug"])["toys"])
            api.add_item("hush2-17", pat, 60)
            cli = lambda *a: Holds.cli(types.SimpleNamespace(server=server), *a)  # noqa: E731
            self.assertIn("warning: Starting is refused.", cli("status")[1])
            code, out, err = cli("session", "start")
            self.assertNotEqual(code, 0)
            self.assertIn("settings set token", err)
            self.assertEqual(cli("settings", "set", "allowOpenAccess", "on")[0], L.EXIT_USAGE, "it asks for --yes")
            self.assertEqual(cli("settings", "set", "allowOpenAccess", "on", "--yes")[0], 0)
            self.assertEqual(cli("session", "start")[0], 0)
            cli("stop")
            cli("settings", "set", "allowOpenAccess", "off")
            self.assertNotEqual(cli("playlist", "play", "hush")[0], 0)
        finally:
            server.stop()


class Offline(unittest.TestCase):
    """A toy that has been offline for the set time is folded away on the page."""

    def setUp(self):
        self.server = Server()
        self.api = api = L.Client(self.server.url)
        api.scan(1)
        api.add_toy("SIM:00:00:00:00:01", "Edger")
        api.connect("edger")

    def tearDown(self):
        self.server.stop()

    cli = Holds.cli

    def test_the_time_is_a_setting_and_the_status_says_how_long(self):
        self.assertEqual(self.api.settings()["ui"]["foldOfflineMins"], 60)
        self.assertIn("foldOfflineMins set", self.cli("settings", "set", "foldOfflineMins", "0")[1])
        self.assertEqual(self.api.settings()["ui"]["foldOfflineMins"], 0)
        self.assertNotIn("offline", self.cli("status")[1])
        self.api.disconnect("edger")
        self.assertRegex(self.cli("status")[1], r"disconnected, offline \d+ s  max")

    def test_switched_off_clears_a_warning_and_needs_a_toy(self):
        code, out, err = self.cli("switched-off", "edger")
        self.assertEqual((code, out), (0, "Edger is no longer thought to be running\n"), err)
        self.assertEqual(self.cli("switched-off", "nobody")[0], L.EXIT_USAGE)


class SessionNew(unittest.TestCase):
    """A session written from the command line, without building it on the toys."""

    def setUp(self):
        self.server = Server()
        self.api = api = L.Client(self.server.url)
        api.scan(1)
        api.add_toy("SIM:00:00:00:00:01", "Edger")
        api.add_toy("SIM:00:00:00:00:02", "Hush2_17")
        both = [p["slug"] for p in api.library("patterns") if {"edge", "hush"} <= set(api.get("patterns", p["slug"])["toys"])]
        self.pat, self.other = both[0], both[1]

    def tearDown(self):
        self.server.stop()

    cli = Holds.cli

    def new(self, *more, name="Evening One", toy="edger", base="8"):
        return self.cli("session", "new", name, "--toy", toy, "--base", base, *more)

    def test_it_writes_the_file_and_touches_no_toy(self):
        before = self.api.state()
        code, out, err = self.new("--length", "1h", self.pat + ":45m", self.other + ":15m:-3")
        self.assertEqual(code, 0, err)
        self.assertIn("saved session evening-one for edger, 1:00:00", out)
        saved = self.api.get("sessions", "evening-one")
        self.assertEqual((saved["name"], saved["length"]), ("Evening One", 3600))
        self.assertEqual(saved["toys"], [{"toy": "edger", "base": [8, 8], "mode": "loop", "items": [
            {"pat": self.pat, "dur": 2700, "level": 0}, {"pat": self.other, "dur": 900, "level": -3}]}])
        after = self.api.state()
        for key in ("toys", "session"):
            self.assertEqual(after[key], before[key], key)

    def test_the_server_loads_what_was_written(self):
        self.assertEqual(self.new(self.pat + ":30", base="5,3")[0], 0)
        self.api.load_session("evening-one")
        toy = self.api.toy("edger")
        self.assertEqual((toy["base"], toy["activity"]), ([5, 3], "idle"))
        self.assertEqual([i["pat"] for i in toy["playlist"]["items"]], [self.pat])

    def test_an_existing_one_needs_replace_or_add(self):
        item = self.pat + ":30"
        self.assertEqual(self.new("--length", "10m", item)[0], 0)
        self.assertIn("--replace", self.new(item)[2])
        code, _, err = self.new("--add", item, toy="hush", base="4")
        self.assertEqual(code, 0, err)
        saved = self.api.get("sessions", "evening-one")
        self.assertEqual(([t["toy"] for t in saved["toys"]], saved["length"]), (["edger", "hush2-17"], 600))
        self.assertEqual(self.new("--add", item, base="2")[0], 0)
        saved = self.api.get("sessions", "evening-one")
        self.assertEqual({t["toy"]: t["base"] for t in saved["toys"]}, {"hush2-17": [4], "edger": [2, 2]})
        self.assertEqual(self.new("--replace", item)[0], 0)
        self.assertEqual([t["toy"] for t in self.api.get("sessions", "evening-one")["toys"]], ["edger"])

    def test_a_placement_is_recorded_only_when_named(self):
        self.api.set_placements({"inner": 13})
        self.assertEqual(self.new("--placement", "inner", self.pat + ":30")[0], 0)
        self.assertEqual(self.api.get("sessions", "evening-one")["toys"][0]["placement"], "inner")
        self.assertIsNone(self.api.toy("edger")["placement"])

    def test_what_it_refuses(self):
        item = self.pat + ":30"
        edge_only = next((p["slug"] for p in self.api.library("patterns") if "hush" not in self.api.get("patterns", p["slug"])["toys"]), None)
        cases = [self.new("nonsense:30"), self.new(self.pat), self.new(), self.new(item, base="13"),
                 self.new(item, base="1,2", toy="hush"), self.new("--placement", "nowhere", item),
                 self.new("--add", item), self.new("--length", "9h", item), self.new(item, name="!!!")]
        if edge_only:
            cases.append(self.new(edge_only + ":30", toy="hush"))
        for code, out, err in cases:
            self.assertEqual(code, L.EXIT_USAGE, out + err)
        self.assertEqual(self.api.library("sessions"), [])


class Placements(unittest.TestCase):
    """Where a toy is used caps it."""

    def setUp(self):
        self.server = Server()
        self.api = api = L.Client(self.server.url)
        api.scan(1)
        api.add_toy("SIM:00:00:00:00:02", "Hush2_17")
        api.connect("hush2-17")

    def tearDown(self):
        self.server.stop()

    cli = Holds.cli

    def test_a_placement_caps_the_toy_and_warns_about_items_over_it(self):
        self.assertIn("no placements yet", self.cli("placements")[1])
        self.assertIn("inner: up to level 6", self.cli("placements", "inner", "6")[1])
        self.assertIn("at most level 6", self.cli("placement", "hush", "inner")[1])
        self.assertIn("(Hush2_17)", self.cli("placements")[1])
        self.assertIn("limited", self.cli("base", "hush", "9")[1])
        self.assertEqual(self.api.toy("hush2-17")["base"], [6])
        pat = next(p["slug"] for p in self.api.library("patterns") if "hush" in self.api.get("patterns", p["slug"])["toys"])
        self.api.add_item("hush2-17", pat, 60, 4)
        self.assertIn("warning: Hush2_17: item 1 asks for level 10", self.cli("status")[1])
        self.assertIn("placement inner, up to level 6", self.cli("status")[1])
        self.assertEqual(self.cli("placements", "inner", "none")[0], L.EXIT_FAILED)
        self.assertIn("has no placement", self.cli("placement", "hush", "none")[1])
        self.assertIn("inner removed", self.cli("placements", "inner", "none")[1])

    def test_bad_values(self):
        for argv in (("placements", "inner"), ("placements", "inner", "21"), ("placements", "inner", "50%"), ("placements", "gone", "none")):
            self.assertEqual(self.cli(*argv)[0], L.EXIT_USAGE, argv)
        self.assertNotEqual(self.cli("placement", "hush", "nowhere")[0], 0)


if __name__ == "__main__":
    unittest.main(verbosity=2)
